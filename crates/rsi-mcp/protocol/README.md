# rsi-mcp-protocol

Configuration explicitly enables at most 64 server identities and selects raw
server Tool names. HTTP URLs are absolute HTTP/S endpoints without user information
or fragments. Optional bearer credentials and stdio environment credentials use
owner-local `rsi.mcp` references. Stdio programs and working directories are absolute,
with explicit argv and non-ambient environment. Configuration and request values
are bounded before execution; no annotation changes authorization.

The complete typed configuration fits 256 KiB of compact JSON. The
[bounded Session serializer](../../rsi-agent/session-protocol/README.md)
measures it directly. Configuration contains no arbitrary JSON subtrees.
Its fixed-depth shape fits the Domain structural limits within that byte
bound. Counting field syntax and separators, each value has at least five
bytes of representation on average except for argument strings and
one-byte tool names. Arguments can be two bytes short at most 256 times
per server. Unique tool names can be one byte short at most 128 times per
server. Even at 64 servers this permits fewer than 61,000 values.

URI template arguments admit at most 64 KiB of compact JSON. Expansion
reads the admitted scalars, ordered lists and sorted maps directly. The
4,096 byte URI limit applies to the expanded and escaped output.

An HTTP transport can name a public OAuth client through `oauth` with
`authorization_endpoint`, `token_endpoint`, `client_id` and optional `scope`.
The operator selects these endpoints and a dedicated MCP credential slot.
Authorization and token endpoints use HTTPS or loopback IP HTTP without
credentials, query or fragment. Settings never contain token values,
authorization codes, client secrets or pending requests.

`ssh_stdio` is distinct from Local stdio. It selects an exact Execution target,
an absolute target cwd and a bounded command (absolute or target-PATH basename).
Arguments and environment use the same finite limits as Local stdio. Execution's
target-program validation rejects overrides of target account and helper lifecycle
environment before credential resolution. This check borrows the command,
names and literals. An unresolved credential contributes its name and framing
with an empty value. The actual value counts at resolution.
Configuration retains references only;
the product checks the precise target/server grant and allowed references before
launching or exporting their values. Both stdio kinds are excluded from ordinary
remote HTTP configuration replacement.
`McpConfig::validate` checks configuration shape, not replacement authority.
The core configuration owner admits private managed HTTP and Local stdio
settings and typed `SshServer` candidates separately, merging them with the
frozen Local Profile stdio configuration.
The SSH server holds the same selection fields as any other server and exactly
one `SshStdio` transport. The `kind` discriminator belongs to the mixed catalog.

Every advertised Tool, including an unselected one, must provide an object
input schema. Check the original description and schema against the
[Tools limits](../../rsi-tools/protocol/README.md) by reference. Invalid
description text is a metadata error. Check the public name against the
actual server and raw Tool name when admitting the manifest.

A complete frozen manifest retains selected flags, original server Tool definitions,
resource descriptors, protocol version, capabilities and attributed instructions.
It contains at most 1,024 advertised Tools and 4,096 resource entries (including
parameterized templates and attributed instructions) across its servers; actual
registration also obeys the Tool Runtime's aggregate 1,024-tool ceiling, reserving
one slot when the shared MCP resource reader is active. Complete RPC frames are
bounded to 16 MiB before JSON materialization. Each manifest must fit the existing
256 KiB Domain state limit and the complete Session baseline's 1 MiB limit. Nothing
is truncated, sharded or replaced by a digest-only record. The server target digest
includes its explicit non-secret configuration.

The complete `{"servers":[...]}` envelope uses the Session Domain's JSON
node and depth limits, including every wrapper, nullable field and extension.
Freezing a server measures its actual compact serialization while hashing it
once. Catalog admission combines those immutable measurements before
publishing a live catalog. The snapshot borrows the same validated servers.

`public_tool_name(server, tool)` is a pure, order-independent function of `(server, tool)`
that is unambiguous on the clean subset and uses a disjoint collision-resistant
fallback namespace:

- **Clean subset (`mcp__{server}__{tool}`)**: emitted if and only if both `server`
  and `tool` are non-empty ASCII `[A-Za-z0-9_-]+`, neither contains `"__"`, `server`
  neither starts nor ends with `'_'`, `tool` does not start with `'_'`, and the
  resulting byte length is at most 64. Stripping `"mcp__"` leaves a unique `"__"`
  boundary at `server.len()`.
- **Disjoint fallback (`mcp_h__{ascii_prefix}_{12hex}`)**: all other pairs—including
  server identities containing dots (such as `github.com`), leading/trailing
  delimiter-adjacent underscores, Unicode names, or clean spellings exceeding 64
  bytes—map ASCII uppercase to lowercase, replace bytes/characters outside
  `[a-z0-9_-]` with `'_'`, truncate the prefix to at most 44 ASCII bytes, and append
  `_` plus the first 12 hexadecimal SHA-256 digits of the canonical JSON
  `(server, tool)` tuple (`<= 64` bytes). Because clean names begin with `mcp__` and
  fallback names begin with `mcp_h_`, the two namespaces never overlap. The 48-bit
  digest prefix is collision-resistant, not a uniqueness proof; `validate_manifest_catalog`
  and the Tool Runtime still reject any duplicate public name before publication.

Raw names are retained independently for RPC calls. The manifest Domain uses codec
version 4; older codecs (including codec 3) are explicitly unsupported, including
saved empty manifests. Restoration never renames saved Tools or substitutes a
current catalog.

`validate_manifest_catalog` owns aggregate counts, strictly ascending unique
server identities, and public Tool-name uniqueness for both decoded manifests
and live frozen catalogs. It does not validate individual server schemas or the
encoded Domain byte limit; those remain required at their respective boundaries.

A manifest's Domain fork policy resets to the child generation's selected initial
manifest. Saved definitions determine restoration; current transport epochs and
verification determine whether execution can proceed. These are distinct facts.

The authoritative supported version list and `LATEST_PROTOCOL_VERSION` live in
`manifest.rs`. HTTP `x-mcp-header` annotations are validated before a complete
manifest is admitted: names are unique case-insensitively, primitive types are
restricted, and paths traverse only direct `properties` chains. Header projection
never grants a new endpoint or changes credential ownership.
