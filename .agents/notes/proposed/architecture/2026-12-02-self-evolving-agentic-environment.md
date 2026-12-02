---
name: Malleable and self-evolving agentic operating environment
comment: Architectural north star extending rsi-meta and the resident multi-surface Host into generative UI, closed-loop capability synthesis, speculative worlds, and ambient workspace awareness
---

## Problem

Even with a clean plugin runtime ([`rsi-meta`](../../../../crates/rsi-meta/README.md)),
a resident multi-surface Service Host ([`rsi`](../../../../crates/rsi/README.md)),
and native coding tools, an agentic harness remains bounded by static human-authored
surfaces and manual workflow curation unless the environment itself supports safe
runtime extension, empirical capability verification, parallel hypothesis testing,
and continuous workspace state awareness.

## Proposal

Evolve RSIversi across four composable architectural layers built directly on
`rsi-meta` Fibers, generation-fenced contracts, and the resident Service Host,
following the open runtime foundation established in
[Open runtime composition and internal ceremony removal](../../implemented/simplification/2026-12-02-open-runtime-and-ceremony-removal.md)
and [Native workspace coding tools, model setup, and live Web UI slots](../../implemented/feature/2026-12-02-native-coding-tools-and-live-web-slots.md):

1. **Malleable Generative Workbench**: Allow agents and workspace plugins to stage
   live ES modules and stylesheets into session-ephemeral or workspace-scoped
   (`.rsi/plugins/`) `WebModuleGraph` and `SlotRegistry` outlets, binding custom
   interactive views (architecture visualizers, profiling flamegraphs, domain
   inspectors, approval dashboards) to typed Host RPC and `/api/v2/mux` streams
   with one-click graduation from session-ephemeral surfaces to versioned workspace
   plugins.
2. **Closed-Loop Capability Evolution**: Mine durable session trajectories and user
   feedback for recurring multi-step friction, tool errors, and manual corrections;
   synthesize candidate Skills, JS Workflows, or native tool addons; replay and
   benchmark candidates inside isolated copy-on-write sandboxed environments against
   held-out verification gates; and promote or prune capabilities based on measured
   pass rate, latency, and token cost.
3. **Speculative Worlds & Comparative Arena**: Couple scoped `rsi-meta` child
   contexts with copy-on-write workspace snapshots/worktrees and durable session
   forks so the Host can dispatch competing architectural approaches or models in
   parallel, evaluate objective build/test/benchmark signals, and present side-by-side
   diffs and trade-offs in a Comparative Arena surface before merging into the main
   workspace.
4. **Ambient Workspace World-Model & Ecosystem**: Maintain an incremental,
   event-driven structural graph of symbols, dependencies, diagnostics, and active
   processes across the workspace so standing `/goal` and scheduled continuations
   react with surgical context rather than cold-scanning files, backed by minimal
   ergonomic TypeScript and Python plugin SDKs over [`rsi-extension`](../../../../crates/rsi-extension/README.md).

## Alternatives considered

Embedding a heavyweight frontend bundler or browser WASM compiler inside the core
Host was rejected because native ES modules plus `WebModuleGraph` and `SlotRegistry`
already support zero-reload runtime mounting with minimal memory overhead. Allowing
unverified self-modifying prompt or tool mutations directly inside the active user
workspace without isolated replay gates was rejected because unverified capability
drift degrades reliability and violates workspace confinement.

## Acceptance criteria

- Ephemeral and `.rsi/plugins/` workspace UI modules mount, communicate over scoped
  `/api/v2/mux` authorities, and dispose cleanly without page reloads or capability
  leaks across unrelated workspaces.
- Synthesized Skills, Workflows, and tool plugins require deterministic pass/fail
  and resource regression evidence in isolated sandboxed replays before promotion
  into active Agent presets.
- Parallel speculative branches execute in isolated filesystem worktrees and child
  runtime scopes without cross-talk, exposing unified diff, test, and cost metrics
  through versioned `rsi-api` contracts.
- Incremental workspace indexing and standing continuations preserve cold-recovery
  safety: reopening a workspace or reading history never grants implicit background
  execution authority without explicit operator activation.

## Risks

- **Capability sprawl**: Unbounded synthesis of overlapping Skills or tools can
  bloat prompt context and degrade tool selection; mitigated by hierarchical lazy
  tool loading and fitness-based retirement of unused or underperforming capabilities.
- **UI authority escalation**: Agent-generated ESM views running in the main
  document realm could invoke administrative mutations if given ambient client
  handles; mitigated by passing capability-narrowed `PluginClientContext` handles
  or isolated sandboxed preview frames depending on trust tier.
- **Resource amplification in speculative runs**: Fanning out parallel worktrees
  and build processes can exhaust disk or CPU on large Rust workspaces; mitigated
  by explicit concurrency budgets, shared read-only target caches where safe, and
  automatic teardown of losing branches.
