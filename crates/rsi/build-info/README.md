# rsi-build-info

`GenerationLease` coordinates nonblocking shared process leases for managed
application publications under `target/rsi-app/<target>/leases/<generation-id>`,
independently of any compile-time monorepo source manifest or build-family digest.
Publication receipts belong to [application distribution](../../../apps/devtools/README.md);
this library exposes no build-family digest, Cargo rerun walk, or frontend pairing lock.

Native processes launched from a managed `target/rsi-app/<target>/generations/<generation-id>/bundle/`
layout retain its generation lock through shutdown, including daemon mode. Garbage
collection can remove only unlocked, inactive publications. Its lease lives at
`target/rsi-app/<target>/leases/<generation-id>`, outside the directory that GC
renames; acquisition is nonblocking and missing managed `.rsi-generation.lock`
markers fail closed. After acquiring the shared lock, the client rechecks that
the managed marker still exists. An opened lease handle alone does not pin a
generation: collection may finish before that handle acquires its lock. Shell
selection can therefore race collection before startup; rerunning the entrypoint
selects current again. External output directories are caller-owned.
