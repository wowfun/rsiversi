# rsi-acp-protocol

This library validates bounded stable-v1 ACP JSON-RPC messages before schema DTO
conversion. NDJSON records contain at most 1 MiB excluding LF; blank, malformed,
batch, duplicate-key and incomplete-at-EOF records are rejected. IDs are integral
JSON numbers or nonempty strings of at most 128 bytes. Incoming JSON additionally
admits at most 65,536 values and depth 32. The [shared JSON decoder](../../rsi-meta/contract/README.md)
checks those limits as it builds the value. Envelope admission moves the
selected fields into the message. Diagnostics are categorical
and do not echo payloads, credentials, commands or provider error text.

The NDJSON framer accepts chunks up to 64 KiB. It borrows complete lines
from that chunk and owns only records spanning reads. An invalid line
length or empty line rejects the chunk before any of its records are
returned. An unterminated suffix remains incomplete at EOF.

Session setup accepts at most eight stdio MCP servers within 256 KiB total.
The bound covers the compact encoded array, including escaping. External
setup messages and locally supplied stdio definitions share the same field
and byte limits. Locally prepared definitions are immutable until consumed
by a client request. Empty arrays need no size pass.
Commands and working directories are absolute. The working directory and its
canonical form are each limited to 4,096 UTF-8 bytes. Server names and environment
keys are unique. Unsupported transports and malformed entries reject the entire
request before any session or process exists. This precedes the upstream schema's
permissive collection deserialization. Missing capability flags mean unsupported.
Inbound typed messages are checked against schemas generated from the exact pinned
stable DTOs before deserialization, so `DefaultOnError` and `VecSkipError` cannot
erase malformed known fields. Schema compilation uses bundled local definitions;
no schema or reference is loaded from a peer or the network.
Stable `session/set_config_option` responses receive the same pre-deserialization
validation, including every returned choice. Operator startup selections are
bounded, ordered string assignments; endpoint launch authority remains with Host.
Malformed capability objects or known flags reject initialization; unsupported
nonempty additional-directory requests reject setup instead of being ignored.
List cursors and Session identities are bounded before backend dispatch.
Agent-side session/set_config_option accepts exact select strings only. Its
configuration ID/value byte bounds and operator startup assignment bounds share
the constants in [`configuration`](src/configuration.rs). Select values allow
2048 bytes so opaque compact `ModelRef` JSON can encode two 256-byte identifiers,
including JSON escaping (1052 bytes at the maximum). Startup and live selection
share this bound; the eight-assignment and independent frame limits still apply.
A Session ID must contain 1 to 256 UTF-8 bytes,
including IDs returned by session/new and those sent on update and permission
messages.
Prompts accept bounded text and resource links. Links are references, not automatic
filesystem or network reads. Permission choices retain the peer's exact IDs and
all four standard kinds; selecting allow-always never creates local authority.

The `observation` module defines external-conversation identities and bounded
observed-history DTOs shared by Host and native/wasm clients. Connection generations,
epochs and local sequences serialize as canonical decimal strings. These identify
local observations; they are neither native Fact identities nor remote durability
receipts. The journal implementation and endpoint launch authority remain outside
this protocol library.

The Host-only `ObservationHistory` Local service gives History read access to
the journal. It exposes saved listings, current directory, visible epoch and
last visible sequence for at most 64 requested identities per call, and
bounded observation pages with their already measured inline byte totals.
An exact read returns one decoded record and
checks the selected cutoff in the same epoch. Missing identities are omitted
from metadata results.
This capability carries no peer controls, permission requests or launch data.
It has no client projection.

The external-conversation Local service exposes only configured endpoint IDs,
explicit new/resume/load, one-shot text submission, bounded observations and exact
permission replies. Resident activity reports live prompt completions for the
current Host and observation epoch. History replay leaves this count unchanged.
Its owner survives detachable clients. New local identities
reconcile only their recorded start; they never authorize a repeated prompt send.
The same contract serves direct interaction and model delegation. Endpoint launch
configuration is Local Host input and is absent from this client capability.
`EXTERNAL_AGENT_TOOL_NAME` is the shared delegation identity used by the Tool
contribution and conversation navigation hints; it is not an ACP wire method.
