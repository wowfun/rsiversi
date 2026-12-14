# Language addon protocol peers

`test_peer.py` is a deterministic stdio Content-Length peer used by `rsi-lsp`
behavior tests. It records received document text and positions to a private
fixture log and supports explicit malformed, hanging and exiting modes. It never
reads developer credentials or real projects. Unit scenarios use real Process
pipes with an explicitly unconfined test Sandbox; native rust-analyzer acceptance
is separate and exercises actual restricted Linux confinement.

Real opt-in acceptance:

```sh
RSI_RUST_ANALYZER="$(rustup which --toolchain 1.97.0 rust-analyzer)" cargo test -p rsi-lsp pinned_rust_analyzer_four_queries_under_native_read_only_sandbox -- --ignored --nocapture
```

This asserts `rust-analyzer 1.97.0 (2d8144b 2026-07-07)`, uses actual Bubblewrap,
creates a private dependency-free Rust project and verifies all four semantic
results, including a cursor after an emoji. Source bytes remain unchanged.
The opt-in acceptance waits within one bounded indexing window for nonempty
results and repeats a read rejected with LSP ContentModified (-32801). Other
query errors still fail immediately; the product does not replay queries.

`prepare.py` checks the exact native rust-analyzer version, creates an isolated
Rust project, and appends explicit language and UI Host leaves. The 1.97.0
toolchain reports commit prefix `2d8144b` on Linux and `2d8144b7` on Windows,
both dated 2026-07-07. The fixture writes UTF-8 source with LF on both systems,
uses a private home and Cargo directory, and searches only the selected
toolchain and system binaries. Windows includes the system root and points
the child user profile at the private home. The Host uses its usual read-only
sandbox for queries. Browser and
desktop scenarios open Service extensions from an attached conversation,
choose Code intelligence and query the pinned provider through the
authenticated standard view. The result must open the actual UTF-16 location
and show the expected current source line. A catalog response cannot establish
a query result.
Their bounded readiness polls explicitly click Repeat query for an empty result
or ContentModified (-32801), including hover; any other displayed read error
fails immediately. The original deadline remains in force across repeats.
Set `RSI_RUST_ANALYZER` to the pinned executable; no installer is invoked.

With the same explicit server and the [shared paired-publication supervisor](../web-product/README.md),
`RSI_PAIRED_BUNDLE=/absolute/bundle node
fixtures/rsi/lsp/browser.mjs /absolute/report` verifies Chromium and Firefox.
`cargo test -p rsi-cli --test service_host_cli language_tui_opens_real_definition_and_closes_service_observation -- --ignored`
exercises the actual PTY. It checks the definition before model work and
selects the last language Tool row by name to inspect the recorded hover.
A separate deterministic provider requests up to eight explicit reads while
that server reports empty hover or ContentModified. The final hover must
contain the expected symbol in the recorded result and provider input.
`RSI_TUI_PTY_REPORT` retains cell frames. The desktop
[product fixture](../desktop-product/README.md) accepts `--language /absolute/rust-analyzer`.
All three open the actual definition after an emoji-containing query and preserve
the source. Inspecting the service view makes no provider request on any client.

Web and Desktop also page a real reference result after replacing its source with
an oversized file: the cached second page must remain available, while explicit
Repeat query must fail source admission. Restoring the private source makes
Repeat query succeed again. Both engines retain screenshots and the restored
source, with no inference requests.
