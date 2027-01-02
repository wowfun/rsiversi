# rsi-meta-contract

This package owns runtime-independent identities and value contracts shared by
Meta core, Profile, Host, and product protocol packages. It contains no Runtime,
Context, Fiber, executor, loader, or product implementation.

Cloning a plugin or instance ID, a Local registration key or factory
provenance shares its immutable text. Equality, ordering, hashing and the JSON string representation use
the exact text. Runtime and Profile owners still apply their own input
limits.

The [JSON value decoder](src/json.rs) builds one ordered value while
rejecting duplicate decoded keys, excess nesting, excess values and trailing
input. The root is at depth zero. Object keys do not consume a value.
Every scalar, including an exact decimal, consumes one value. The importing
protocol owns byte framing, limits, decimal policy, envelope validation and
public diagnostics. Decoding needs no Runtime or process capabilities.

For null, booleans, the empty string, the empty array and the empty object,
`fixed_json_encoding` borrows the exact compact UTF-8 bytes. Each is one
node with no descendants. Config admission and identity construction share
that encoding.

For an already parsed value, `inspect_json` checks the same depth and
node conventions. The caller supplies the number policy and may ask for
the compact UTF-8 length in the same walk. The walker visits children in
document order and retains only iterators for open containers. Its call stack
is independent of the input depth. A raw string that cannot fit
needs no escape scan. Even then the walker checks the rest of the structure
and numbers before reporting the byte decision. The string length helpers
count quotes around a string and escapes within it. `JSON_ESCAPE_WIDTHS`
gives the encoded width of each UTF-8 byte inside the quotes so a protocol
can measure a string during its own byte checks.

`SortedJson` serializes a borrowed, already bounded value with each object's
keys in ascending Rust string order. Arrays keep their input order. Ordered maps
stream directly and unsorted maps need only a list of borrowed entries at each
open level. The original document order stays intact.

The compact JSON writer measures or forwards serialized UTF-8, including
escapes, without a document buffer. The importing protocol owns structural
limits and supplies the byte limit. The writer stops before sending a chunk
that would exceed that limit. A serialization, size or output error may leave
a partial prefix. Discard that output on failure.

Linked and native resolvers construct `FactoryIdentity`; executable
`PluginFactory` implementations do not report their own identity. `PluginId`
names one statically registered implementation, while `InstanceId` names one
Profile application of that implementation.

The Runtime admission boundary validates nonempty bounded plugin/revision
provenance and requires native artifact provenance to contain an exact
lowercase SHA-256 digest before a Fiber can retain it.
