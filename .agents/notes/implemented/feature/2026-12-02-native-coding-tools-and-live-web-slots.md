---
name: Native workspace coding tools, model setup, and live Web UI slots
comment: Adds native read/glob/grep/write/edit tools, raises tool/session ceilings, ships revisioned Web model setup and export, and wires live SlotRegistry hot-mounting
---

## Problem

Working effectively on real repositories and extending the workbench at runtime
exposed four practical capability gaps:

1. [`rsi-files-tools`](../../../../crates/rsi-files/tools/README.md) exposed only
   low-level hex/page `file_read`, `directory_list`, and `present` operations,
   lacking ergonomic line-numbered `read`, workspace `glob` and `grep` search, and
   atomic `write` and `edit` tools expected by modern coding models.
2. Conservative protocol ceilings (`64` registered tools, `256` conversation
   messages, `2` running subagents, `8` MCP servers, `64 KiB` Desktop clipboard)
   artificially truncated long multi-step engineering sessions and multi-server
   tool compositions.
3. [`apps/web`](../../../../apps/web/README.md) lacked first-run provider/credential
   setup, online model discovery, session-vs-turn model selection, and verified
   streaming Markdown/JSON session export, forcing users to configure credentials
   and models outside the browser UI.
4. Although `SlotRegistry` existed in `apps/web/src/kernel/slots.ts`, neither
   `GovernedModuleLoader` nor `workbench-view.ts` passed a live client context to
   `web_module` plugins or rendered registered slot contributions into the DOM.

## Decision

Implement these capabilities natively in RSIversi with zero external-harness
prefixes or protocol coupling:

- **Native workspace coding tools**: Register `read`, `glob`, `grep`, `write`, and
  `edit` in `rsi-files-tools` alongside `file_read`, `directory_list`, and `present`,
  and include `read`, `glob`, and `grep` in default read-only plan/subagent allowlists
  ([`rsi-agent-plan-policy`](../../../../crates/rsi-agent/plan-policy/README.md)).
  `read` returns bounded line-numbered UTF-8 slices (`offset`, `limit`, binary
  rejection); `glob` and `grep` traverse bounded workspace snapshots while skipping
  ignored VCS/build trees; `write` and `edit` enforce `SandboxMode::WorkspaceWrite`
  or `DangerFullAccess`, preserve CRLF/LF line endings, and commit via synced
  temporary files and atomic renames.
- **Scaled runtime ceilings**: Raise `MAXIMUM_REGISTERED_TOOLS` and `MAX_TOOLS` to
  `1,024`, `MAX_MESSAGES` to `16,384` (`MAXIMUM_EVIDENCE_CONTENT_COUNT = 8,388,608`),
  `MAXIMUM_AGENT_TREE_DEPTH` and `MAXIMUM_RUNNING_AGENT_TREE_NODES` to `8`,
  `MAXIMUM_SERVERS` to `64`, `DEFAULT_SSE_FRAME_BYTES` / `MAXIMUM_FRAME_BYTES` /
  Desktop bridge payloads to `16 MiB`, and admit `oneOf` / `anyOf` combinators in
  `ToolOutputDeclaration`.
- **Revision-fenced Web setup and verified export**: Add `SetupController` and
  `settings-view.ts` in `apps/web` over [the Configuration API](../../../../crates/rsi/configuration-api/README.md), `rsi-ai-models-api/3`,
  and `rsi-settings-api/4` with synchronous secret input wiping, online `/models`
  discovery (`deepseek-flash` / `deepseek-v4-pro` `1M` capacities and default
  `/responses` wire selection), pre-admission `ApiError::EpochStale` (`409`) retry
  fencing, and credit-gated streaming Markdown/JSON export across Browser (`Blob` /
  `FileSystemWritableFileStream`) and Desktop (`rsi.desktop.bridge` v6). Filter
  empty tool-only intermediate assistant steps out of `Chat` mode while preserving
  full reasoning and tool payloads in `Trajectory` mode.
- **Live `SlotRegistry` hot-mounting**: Pass `PluginClientContext` (`slots`,
  `controller`, `mux`, `bridge`) into `GovernedModuleLoader` (`rsi-esm-v1`
  `activate(ctx, config)` and 3-argument `rsi-cjs-v1` `require("@rsiversi/client")`),
  render live `conversation.composer.toolbar` and `sidebar.right.tab` outlets in
  `workbench-view.ts`, and dispose module cleanup callbacks and stylesheets in
  place on manifest transitions without reloading the page.

## Alternatives considered

Porting tool implementations under external compatibility names or delegating basic
file edits to shell scripts would violate repository naming independence, degrade
Windows compatibility, and weaken structured diff/sandbox enforcement. Buffering
entire session transcripts in JS strings during browser export was rejected in
favor of contiguous byte-offset streaming chunks bounded at `32 MiB` for `Blob`
downloads and unbounded streaming on `FileSystemWritableFileStream` and Desktop.

## Consequences

Agents can inspect, search, create, and edit workspace files natively across Linux,
WSL, and Windows without shell wrappers, configure providers and models end-to-end
from a zero-config Web launch, export live conversations with exact byte-offset
verification, and hot-mount or hot-dispose Web UI plugins into live workbench slots
without losing active session state.
