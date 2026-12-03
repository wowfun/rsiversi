---
name: Unambiguous MCP tool names and per-request compatible stream usage snapshots
comment: Emits clean mcp__{server}__{tool} names on the unambiguous ASCII subset with a disjoint mcp_h__ fallback under codec v4, and normalizes cumulative Chat Completions usage chunks once per request
---

## Problem

1. [`rsi-mcp-protocol`](../../../../crates/rsi-mcp/protocol/README.md) previously
   truncated and appended `_<12hex>` to every public MCP tool name
   (`mcp__fixture__lookup_d50e2c757389`), adding hash noise to unambiguous ASCII
   identifiers while leaving an un-reconciled test/documentation mismatch after
   raising tool and resource ceilings to `1,024` and `4,096`. Naive removal of the
   digest suffix would make `(a_, b)` and `(a, _b)` collide on `mcp__a___b` or allow
   literal tool names to collide with hashed fallbacks.
2. [`rsi-ai-openai-compatible`](../../../../crates/rsi-ai/openai-compatible/README.md)
   hard-failed whenever an OpenAI-compatible gateway emitted more than one non-null
   `usage` chunk in a single SSE stream (such as mid-stream cumulative usage on
   tool-call deltas followed by a final usage-only frame).

## Decision

- **Pure, order-independent MCP naming (`MANIFEST_CODEC_VERSION` `3 -> 4`)**:
  `public_tool_name(server, tool)` emits `mcp__{server}__{tool}` if and only if
  both components are non-empty ASCII `[A-Za-z0-9_-]+` containing no `"__"`,
  `server` neither starts nor ends with `'_'`, `tool` does not start with `'_'`,
  and the resulting byte length is `<= 64`. All other `(server, tool)` pairs—
  including dotted server IDs such as `github.com`, delimiter-adjacent underscores,
  Unicode names, and `> 64`-byte clean spellings—use the disjoint fallback prefix
  `mcp_h__{ascii_prefix_up_to_44}_{12_hex_sha256}` (`<= 64` ASCII bytes). Because
  `mcp__` and `mcp_h_` are disjoint prefixes and the clean subset has a unique `"__"`
  separator after `"mcp__"`, naming is unambiguous on the clean subset, collision-resistant
  on the fallback, and independent of discovery order. Aggregate duplicate rejection
  remains enforced in `validate_manifest_catalog` and `ToolRegistrar`. Codec 3
  manifests remain in an untouched historical test fixture and are explicitly
  refused at restoration.
- **Exact model profiles retained**: `ChatCompletionsConfig` keeps exact per-model
  `LanguageModelLimits` declarations rather than synthesizing wildcard capacities
  for undeclared model strings.
- **Per-request cumulative SSE usage snapshots**: `ChatCompletionsAdapter` accepts
  repeated identical or monotonically non-decreasing cumulative `usage` chunks
  within a single stream, rejects decreasing counters or conflicting cache aliases,
  resets counter state per request, and emits canonical `LanguageEvent::Usage`
  at most once after terminal `finish_reason` verification.

## Alternatives considered

Escaping dots or underscores inside `mcp__` to keep dotted server IDs (`github.com`)
on the clean path was rejected because a second escaping grammar reintroduces
collision edge cases with literal escaped identifiers; routing dotted server IDs to
`mcp_h__` keeps the rule minimal and deterministic while operators who prefer clean
names can name the local server `github`. Emitting intermediate `LanguageEvent::Usage`
events on every chunk was rejected because the canonical `rsi-ai-protocol` stream
contract admits at most one settled `Usage` event per attempt.

## Consequences

Readable MCP server and tool pairs expose clean `mcp__{server}__{tool}` names to
language models without sacrificing collision resistance on arbitrary Unicode,
dotted, or oversized identifiers. OpenAI-compatible gateways emitting cumulative
mid-stream and terminal usage chunks stream cleanly while preserving strict
monotonicity and terminal checks.
