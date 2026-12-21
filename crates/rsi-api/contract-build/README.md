# rsi-api-contract-build

Each protocol owner declares `{ "name": "rsi.example", "version": 1 }` in
`wire-contract.json`. Names start with a lowercase ASCII letter and contain at most
128 lowercase letters, digits, dots, underscores or hyphens. Versions are positive
u32 values. The closed declaration is at most 1 KiB, rejects duplicate or unknown
fields, and is parsed without external runtime dependencies.

Protocol owners parse their declaration directly at compile time via
`parse_wire_contract_const(include_str!(...))` (exposed through
`rsi_api_protocol::wire_contract!()`), avoiding per-crate `build.rs` scripts.
Only `wire-contract.json` is an input; source files, dependency versions, platform
code and compiler versions do not participate in protocol identity. Protocol owners
version incompatible wire semantics and maintain actual codec conformance tests.

`cargo xtask verify-protocols` calls `read()`, which executes the exact same
`parse_wire_contract_bytes` parser over all discovered declarations and enforces
unique protocol ownership; it neither rewrites files nor compares against Git history.
