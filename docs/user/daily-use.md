# Daily use

[简体中文](../i18n/zh-CN/user/daily-use.md)

A conversation belongs to the selected workspace and keeps its own saved history.
Choose an existing conversation to continue it, or **New Session** for a
fresh context. Changing the default model affects new conversations.

Use the stop control to cancel an active response. Wait for its settled state
before retrying; closing a tab alone does not cancel work. File edits may already
have happened before cancellation, so inspect the workspace before repeating a task.

Browsers signed in to the same Host share its workbench. You can start a draft
in one window and approve a tool call in another. Browser reloads and additional
tabs use the current browser cookie. If you clear cookies or lose a link,
run `rsi web` to get a fresh one. Each link works once and expires after
ten minutes.

If you revoked the local browser device and want to restore access, first
finish work in all clients using this Host. Run `rsi host stop` to disconnect them,
then `rsi web` to start the Host and authorize a new credential. Stopping
the Web listener alone leaves the device revoked. See the
[Web launch contract](../../apps/serve/README.md).

## Stop and switch interfaces

Windows and Linux applications using the same config and state homes share a
resident Host. TUI, Web and Desktop can run together. Closing an interface detaches
that client; it does not stop the Host or cancel another client's response.
Use Ctrl+C to leave a terminal interface and allow its cleanup to finish.

`rsi web` opens a new launch link and returns. `rsi web status` inspects its
listener; `rsi web stop` stops that listener. `rsi host stop` stops the shared
Host and disconnects all its clients. See the
[Host ownership contract](../../crates/rsi/core/README.md).

Device administration connects to the same Host. For example, in PowerShell:

<!-- rsi-example id=devices-windows platform=windows -->
```powershell
rsi devices list
```

Then pass the listed device ID to `rsi devices revoke DEVICE_ID`.
Keep registration receipts private because they contain a token.

## Find your data

Run `rsi config paths` to see the selected configuration, data, state, cache and
scratch directories without creating them. Add `--legacy` to report known old
credential paths; it never reads or imports their contents.

Every platform uses the `rsiversi` directory below the corresponding XDG root,
with defaults below the user home. Absolute `XDG_CONFIG_HOME`, `XDG_DATA_HOME`,
`XDG_STATE_HOME` and `XDG_CACHE_HOME` override those parents. Empty variables use
the defaults; relative values are ignored with a diagnostic.
`--config-home`, `--data-home`, `--state-home`, `--cache-home` and `--tmp-home`
select final paths without adding a suffix. Relative CLI paths resolve from the
calling directory. Stop the Host before backing up config, data and state;
keep credentials private. Old `rsi` directories are not imported or deleted
implicitly. Do not delete these directories to fix a build failure: build
outputs live under the checkout's `target` directory.

The [Host path contract](../../crates/rsi/core/docs/launch.md) owns exact path resolution.
