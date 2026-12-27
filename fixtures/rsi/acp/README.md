# ACP interoperability

This fixture uses the exact TypeScript ACP SDK 1.4.0 in a separate Node process.
It communicates with the built product over stdio. It does not import RSI's
protocol driver, Session adapter or private composition implementation.

The [session scale benchmark](../parity-bench/README.md) starts a deterministic
history peer from this same fixture, using the pinned SDK. The peer emits
different body markers for the original and replacement external sessions.
Run `node --test fixtures/rsi/acp/history-peer.test.mjs` to check both replies
over stdio from an unrelated working directory.

Install with `npm ci --prefix fixtures/rsi/acp`. Run `node
fixtures/rsi/acp/verify.mjs --binary target/debug/rsi --output OUTPUT`. The
default fixture starts an isolated deterministic provider and fresh product
configuration. Its `rsi.toml` selects the fixture Service Profile for the resident
Host, which is stopped after the stdio client exits. A private [personal home](../../../crates/rsi/core/docs/launch.md)
keeps Agent and Skill discovery in the fixture tree on all platforms without
rewriting the provider Profile. The startup regression checks the selected root.
After Host shutdown the driver removes its temporary product state and workspace.
A failed stop leaves the directory intact and identifies it in the failure report. Live verification is opt-in with `--live-env .local/dev/.env`;
only `DEEPSEEK_API_KEY` is read, and reports contain no credential values.
Live mode also requires `RSI_LIVE_MODEL` and the three explicit
`DEEPSEEK_*_TOKENS` limits described by the [Web fixture](../web-product/README.md).
It uses the same DeepSeek profile and credential owner as that fixture.
The live prompt uses the available native shell and checks exact file bytes;
it does not require a Unix shell on Windows.
`node --test fixtures/rsi/acp/live-startup.test.mjs` checks live configuration
and child credential routing with synthetic inputs and a stub launch.
The Python live launchers share the bounded, line-local key reader in
`../live.py`; `python3 fixtures/tools/python-tests.py fixtures/rsi` verifies it
with synthetic environment files.

The fixture records initialization, new/prompt, paged native history load,
resume, close and process exit. Protocol interoperability, real provider
success and product visual evidence are distinct validation surfaces.

`agent.mjs` exercises the reverse role: the independent SDK is the Agent and the
Rust Host is its client. After installing the pinned package, run
`RSI_ACP_SDK_NODE="$(command -v node)" cargo test --locked -p rsi-acp-host
--test host independent_sdk_agent -- --ignored --nocapture`. The peer checks the
canonical working directory at each setup, including the ordinary local drive
spelling on Windows in the browser fixture. The test covers exact permission
options, resume without replay, 1,200-record load and process cleanup.
`agent.py` is the deterministic byte peer shared by Host and native delegation
and Linux PTY tests (including a Host without a native model); its results are not independent SDK interoperability evidence.

Browser checks require the [shared paired-publication supervisor](../web-product/README.md).

`RSI_WEB_ASSETS=/absolute/assets RSI_WEB_BINARY=/absolute/rsi node
fixtures/rsi/acp/browser.mjs /absolute/report` runs Chromium and Firefox against
the real service and independent SDK Agent. A real conversation with the
deterministic provider must render the started external conversation's identity
once in its Tool result, with the endpoint and recorded state. Inspect must
open the saved snapshot in Trajectory with that same identity, endpoint,
generation and capabilities. At 430 px, Wrap JSON must reveal long identities
without horizontal clipping and keep the capabilities row reachable.
The authenticated external conversation API checks that
same peer's four permission choices, a repeated permission, literal reply,
source window, cancel, resume and paged Load. A new remote session is created
exactly once. The fixture waits for every observed peer to exit. Only the
Tool result and its associated conversation are product rendering evidence.
The [Desktop scenario](../desktop-product/README.md) runs the same checks
through WebKitGTK. As in the Web fixture, set `RSI_WEB_BROWSER` for a single
engine with a matching executable override.

`mcp.py` is the independent private MCP byte fixture used by native ACP tests.
Its PID marker becomes readable after startup, including signal setup for
the stalled peer. On [stdio disconnect](../../../apps/acp/README.md) the CLI
test checks that the resident Host reaps this PID within the shutdown deadline.
It checks explicit Session close at the response. The optional call marker
records fixture tool arguments. Credential checks never return credential values.

`python3 fixtures/rsi/acp/opencode-live.py --bundle /absolute/paired-bundle --report
/absolute/new-report` exercises an installed OpenCode through the actual RSI
browser, Host and managed ACP process. It explicitly selects the advertised model
and effort before prompting, then checks a real file edit, permission, resume,
load and reaping. It starts with `opencode/muse-spark-1.3-contributor-free` / `xhigh`;
only a confirmed provider availability failure during a tool-free probe permits
a separate attempt with `opencode-go/deepseek-v4.1-flash` / `max`. A tool-stage or
unknown transport failure does not replay work on another model.
`--fallback-after /absolute/earlier-report/result.json` reuses a recorded primary
availability failure and starts a fresh fallback attempt; its result retains the
original evidence path.
The explicit bundle selects both artifacts, overriding inherited binary/assets
selectors, and uses the [shared fixture supervisor](../web-product/README.md).
`python3 -m unittest discover -s fixtures/rsi/acp -p 'test_*.py'` checks this
launcher with synthetic auth and a stub child, without invoking OpenCode.

This opt-in fixture uses only the two selected providers from an explicitly
read OpenCode credential file (default `~/.local/share/opencode/auth.json`), held
in a private temporary directory removed on exit. OpenCode configuration and
sessions are isolated from user state. Its own SQLite message records establish
the actual provider/model/variant for all three prompts, independently of the
requested settings and browser text. Reports exclude credentials and raw provider
error bodies. The executable's reported version is evidence of the installed
binary, not proof that it was built from the reference source checkout.
