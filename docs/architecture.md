# RSIversi monorepo architecture

RSIversi is a malleable, self-evolving agentic operating environment organized as a family of independently usable Rust products over a single capability runtime. Each product owns its public contract, trust boundary, and verification policy; the root owns only one-way dependency direction and workspace governance. Hard confinement and cryptographic verification live strictly at genuine external, OS, network, and durable-blob boundaries; in-process composition and runtime capability/UI extension avoid redundant re-hashing, two-pass counting serialization, or static build-family pairing locks.

The [developer preview safety guide](../SAFETY.md) describes operator choices
for tools, plugins and paired devices.

Repository tooling owns deterministic format-test mechanics in
[`rsi-persistence-testkit`](../crates/tools/rsi-persistence-testkit/README.md).
It is a development dependency; format versions, codecs, writer evidence and
compatibility decisions stay with each persistence owner.

[`rsi-meta`](../crates/rsi-meta/README.md) is the lowest runtime layer. It owns
one `Runtime -> Context -> Fiber` lifetime graph, direct typed Local contracts,
and generation-fenced Portable contracts. Native ABI, Profile loading, and
application composition remain outside core.

[`rsi-meta-profile`](../crates/rsi-meta/profile/README.md) owns the bounded,
ordered Profile program, pure expression preflight, source watching, live
convergence, and typed local control plane. [`rsi-host`](../crates/rsi-host/README.md)
is the generic static composition SDK: it freezes explicit factory and marker
catalogs plus the Profile environment, then bootstraps exactly one Profile
without owning product implementations or introducing a second runtime.

[`rsi-api`](../crates/rsi-api/README.md) owns transport-independent API identities
and retained wire-buffer budgets. Its Portable adapter transfers explicitly
supplied API authority through Meta capabilities; product domains own semantic
target narrowing. Domain operations and durable semantics remain
with their owning product; the API foundation does not import those products.

Base capability families own Storage, Settings, Credentials, Media, Tools,
Commands, Approval, User Questions, Sandbox, Process, PTY, Shell, Jobs, Apply-Patch,
Workspace, and Files. Their protocols and deterministic test support are libraries;
stateful providers, registries, schedulers, and policy implementations are
ordinary `rsi-meta` plugins. `rsi-meta` and `rsi-host` do not know those
products, and `rsi-host` does not select a default implementation.
The [Spill family](../crates/rsi-spill/README.md) owns best-effort output storage
and opaque retrieval locators. Process consumes its generic capture sink; Tools
and Agent own result presentation and Session association. Spill files do not
enter the durable Media reference graph.
The [Execution family](../crates/rsi-execution/README.md) owns location coordinates
and grouping of execution providers; it does not own target grants, SSH transport
or Session scheduling. The [SSH family](../crates/rsi-ssh/README.md) owns bounded
target connection inputs and transport mechanics under product-issued authority.
The [Node runtime family](../crates/rsi-node/README.md) (`crates/rsi-node/core`,
package `rsi-node-runtime`) owns bounded native Node executable configuration,
strict platform environment allowlisting and startup version/architecture
probing without product, Agent, Jobs or program execution semantics. Its startup probe
validates only an operator-configured native binary (never model input, with
zero workspace, Session or credential authority) under `env_clear()`, a strict
platform allowlist, null `stdin`/`stderr`, a 1 MiB output cap, a five-second
timeout and deterministic child kill-and-wait reaping; runtime worker processes
(`rsi-plugin-host`, `rsi-agent-program`) continue to spawn and reap exclusively
through `Process` and `Sandbox` (`sandbox.confine` + `duplex.spawn`).
The [native Files library](../crates/rsi-files/native-fs/README.md) supplies shared
directory-handle mechanics; callers retain their own trust and authorization policy.

[`rsi-pty`](../crates/rsi-pty/README.md) owns live terminal scopes, bounded ANSI/VT100
screens and attachment/controller state. Process owns the native PTY, byte I/O
and reaping. Sandbox owns its explicit PTY enforcement plan. The standard product
binds terminal scopes to persisted Session authority and service-generation
lifetime; the Agent Kernel and durable Session format do not own terminals.

[`rsi-ai`](../crates/rsi-ai/README.md) owns provider-neutral Language and Image
contracts, exact routing, provider authoring, and transports. Routers and
provider implementations export ordinary plugin factories; no family-level
Meta adapter owns their lifecycle.

[`rsi-agent`](../crates/rsi-agent/README.md) owns durable session, turn, and
Store contracts, the Agent Kernel, context construction, execution, and
Store adapters. It also owns bounded preset discovery/authoring and immutable
per-preset composition generations. Global providers create unpublished Tool
catalog stages; Agent-only contribution plugins register through a write-only
registrar. The sealed catalog, selected context builder and hidden Scope form
the exact generation pin retained by drafts, resident sessions, delayed Tool
work and checkpoint maintenance.
An explicitly mounted application can contribute a second, request-scoped Tool
catalog. Agent captures its registration bindings before a Conversation request
series. The application's own process and Fiber continue to own its tool bodies.
Runtime-composed implementations are independent ordinary plugins; protocol
and test-support packages are libraries.
The product supplies read-only application tool receipts to Agent Kernel cold
recovery independently of the application process and its browser routes.
The [Agent Goal domain](../crates/rsi-agent/goal/README.md) owns Goal state,
round allocation and report settlement through those composition contracts.
Kernel continuation admission provides live authority separately from durable
state. Kernel also consumes the public Jobs status types to relay an executor's
existing claim-bound read port; Jobs scope ownership stays with the executor.

[`rsi-mcp`](../crates/rsi-mcp/README.md) owns operator-selected external protocol
servers, finite frozen catalogs and connection retirement. It consumes Process,
Sandbox, Credentials, Media, Tools and generic Agent composition seeds.
[`rsi-extension`](../crates/rsi-extension/README.md) owns a bounded duplex host
for trusted external processes. Its core has no language or Agent semantics;
its Agent adapter stages ordinary typed domain proposals and retained CAS data.
Process and Sandbox retain execution ownership, and Agent retains canonical
publication. A process reply is never a durable commit receipt.
[`rsi-retrieval`](../crates/rsi-retrieval/README.md) owns model-selected public-web
URL policy, bounded retrieval and attributed source results. Their configuration
and model adapters remain above generic Agent and Meta contracts; neither moves
network policy into Kernel or Context.

[`rsi-acp`](../crates/rsi-acp/README.md) owns bounded stable ACP wire validation,
correlation and drain over explicitly supplied byte transports. Native Agent
durability remains with Kernel; subprocess confinement and reaping remain with
Sandbox and Process. External-agent observations do not become native Agent Facts.

The optional [`rsi-lsp`](../crates/rsi-lsp/README.md) source addon owns bounded
read-only language-server queries over Process, Sandbox and Files. Its Tool and
the product's [language UI](../crates/rsi/lsp-ui/README.md) consume the same semantic
results; the foundation addon does not depend on product clients or UI.

The standard [`rsi`](../crates/rsi/README.md) product owns application composition,
the local Service Host, Session adapters and native and browser clients.
Its [product architecture](../crates/rsi/docs/architecture.md) defines their
ownership and connections. It consumes foundation contracts without moving
Agent durability or capability policy into presentation or transport.

Dependencies point from the standard product through product implementations
and protocols toward `rsi-meta`; foundation packages never depend back on a
composition or application package. A product may consume another product's
typed contract, but it may not acquire a privileged lifecycle adapter.
Serialized metadata uses the owning protocol library. An in-process service
contract may also consume another family's opaque live capability; a protocol
package name does not make that capability serializable or imply authority.

Reusable product components live at `crates/<product>/<component>`. The
workspace-wide [observation primitives](../crates/rsi-counters/README.md)
sit directly under `crates/` with no dependency on any product. The standard
RSI product's executable applications and their explicit catalog live at
`apps/<app>`; application packages consume product libraries, never the reverse,
including build and test dependencies. Runtime plugin identity does not determine
source placement. Assets compiled into a library live with that library;
standalone schemas, fixtures and examples retain their product namespaces.
Repository verification tools live below `crates/tools/`; application development
and distribution belong to the application layer. Current behavior is documented
at its owning product or package rather than duplicated at root.
An upstream Rust library maintained with local changes lives under
`vendor/<package>`. Its package README identifies the upstream revision,
license and local behavior. Workspace consumers share the same library source.
English RSIversi user tutorials live in `docs/user`, with translations under
`docs/i18n`; their links lead to those owning contracts for implementation details.
The repository [development guide](development.md) describes ordinary debug
workflows. Thin source entrypoints live in `scripts`,
while application development and publication logic stays in `apps/devtools`.

Workspace crates share one `serde_json` policy from the root dependency table:
object insertion order and exact JSON number text are preserved. No leaf crate
may change those process-wide Cargo features, because feature unification must
not make `Value` equality, hashing, or round trips depend on the selected build
graph.
