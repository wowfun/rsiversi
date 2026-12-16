# Troubleshooting

[简体中文](../i18n/zh-CN/user/troubleshooting.md)

This reference covers source installation and local Web/TUI/Desktop. Start with the exact
error from the owning terminal. Include the OS, shell, revision and command when
reporting a problem; remove API keys, launch tickets and device tokens.

| Symptom | Next step |
| --- | --- |
| Optional package missing | Install it with `rsi plugin install NAME` or an explicit local package. See [installation](source-install.md). |
| Source build prerequisite missing | Install the prerequisites for that producer from [installation](source-install.md), then rerun the build. |
| PowerShell refuses the script | Use the process-level command in [installation](source-install.md); organization policy may require its administrator. |
| Node or pnpm uses a wrong version | Select the versions declared by the Web package and its lockfile before building Web. |
| Long-path failure | Move the Git checkout to a shorter path on local NTFS. Check Git long-path configuration and OS policy. The script changes neither. |
| Build failed | Inspect the producer output or the bounded source-build diagnostic. A failed watched build retains the last admitted package. |
| Port in use or denied | Stop your previous instance, or launch Web with `--port 0` for a free port. Use the newly printed URL. |
| Browser did not open | Copy the full launch link or use `--no-open`. Do not copy only the origin on first login. |
| Login link no longer works | Run `rsi web` again to obtain a new link. A ticket is single use and expires after ten minutes; see [Web launch](../../apps/serve/README.md). |
| Configuration is read only | Reopen through the current local launch link. A remote device needs an explicit configuration grant. |
| No default model | Choose a **Default Conversation Model** in **Settings → Models** and start a new conversation. If the list is empty, [configure a provider](model-setup.md). |
| Authentication rejected | Verify the endpoint and **Key name**. Check whether the provider accepts that key. |
| Unknown model or protocol error | Check the exact model identifier, endpoint and protocol with the provider. |
| Host already owned | Normal applications share the resident Host. For maintenance, use `rsi host stop` with the same homes. Do not delete the owner lock; see [Host ownership](../../crates/rsi/service-host/README.md). |
| TUI refuses mintty/conhost | Open PowerShell or Git Bash inside Windows Terminal. Do not wrap it in winpty; see [terminal requirements](../../apps/terminal/README.md). |
| Workspace rejected | On Windows, select a folder on a fixed local drive. Avoid network paths and junctions. Keep private state on a volume with persistent ACLs. See [platform support](../../crates/rsi/README.md). |

## Windows capability limits

Web, TUI, Desktop and ACP share the resident [Service Host](../../crates/rsi/core/README.md).

The standard agent can run restricted PowerShell commands through pipes. In
workspace-write mode the sandbox permits writes in the selected workspace
subject to its existing ACLs. Read-only mode denies those writes. These modes
use a restricted token and retain host networking. Restricted interactive PTY
execution is unavailable. [Workspace review](../../crates/rsi/workspace-review/README.md)
uses Git with read-only access for local inventory. Check that Git is available
and the selected folder belongs to a repository.

Manual Web terminals use native PowerShell through ConPTY with the current user's
OS permissions. The terminal footer shows this access; Agent permissions are
unchanged. Interactive input, resize and process-tree cleanup are supported.

Completed local command output uses the same best-effort Spill cache on Windows
and Linux. Retained output can expire; use the output card or `output_read` while
the locator is available.

Linux SSH targets, Browser/Automation and MCP Profile management are
also outside this Windows release scope. A visible action may return a specific
unavailable diagnostic. Use Linux/WSL for those supported Linux workflows; do not
interpret the Windows build as full platform parity.
