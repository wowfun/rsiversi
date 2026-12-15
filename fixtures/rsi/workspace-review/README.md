# Workspace review acceptance

With the [shared paired-publication supervisor](../web-product/README.md),
`RSI_PAIRED_BUNDLE=/absolute/bundle node fixtures/rsi/workspace-review/browser.mjs REPORT`
uses the real CLI HTTPS service, a deterministic model provider and Chromium / Firefox.
The driver stages a dirty Git worktree in the initial default workspace.
It verifies that the composer selected that directory before the first prompt,
edits one file, reads the most recently accepted interval for the resulting conversation,
opens the exact diff and checks that it stays open at a narrow viewport. UI reads cause no model calls.
Git and browser dependencies are explicit; all state is private temporary fixture data.
The shared surface renderer also has a native PTY integration test and the desktop
product fixture's `--workspace-review` scenario exercises its real WebKit bridge.

Opt-in live acceptance additionally supplies `RSI_LIVE_ENV_FILE` and
`RSI_LIVE_MODEL`. Only this explicit mode reads `DEEPSEEK_API_KEY` from that file.
The [shared live limits](../web-product/README.md) must also be supplied explicitly.
The bounded credential parser and quoted model tables are shared with the other
Web live probes.
Live mode uses Chromium and the actual DeepSeek provider. The standard native
tool is PowerShell on Windows and `apply_patch` on Linux.
No key is written into the report. The default scenario never reads credentials.
