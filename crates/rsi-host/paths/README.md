# rsi-host-paths

`rsi-host-paths` owns `HostPaths`: the frozen five-root filesystem authority
(`config`, `data`, `state`, `cache`, `tmp`) validated for absoluteness without
filesystem I/O, environment discovery, or runtime dependencies. Clones share
the five immutable paths and preserve each root's exact platform spelling.

Offline maintenance crates (`rsi-installation`, `rsi-service-lifecycle`) and
the static composition SDK (`rsi-host`, which re-exports `HostPaths`) share
this value type without pulling in `rsi-meta`, `rsi-meta-profile`, or script
evaluators.
