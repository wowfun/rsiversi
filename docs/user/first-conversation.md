# Your first conversation

[简体中文](../i18n/zh-CN/user/first-conversation.md)

RSIversi is a local AI workspace with a browser interface and an optional terminal
interface. You bring a model provider account and API key. The provider may charge
for requests. RSIversi is pre-release; saved formats can change between revisions.

## Install and open

Follow [Install from source](source-install.md), then run the Web command from
your checkout. `rsi web` opens a one-time sign-in link in the browser and
returns. If the browser stays closed, copy the complete link from the terminal
into your browser. Keep it private.

You should see the conversation workspace. An empty model list is normal on
first launch. You do not need to edit a Profile or JSON file.

## Connect a model

Open **Settings → Models & access**. [Configure a model](model-setup.md) walks
through its three separate saves: credential, provider, and default model.
A saved API key alone does not configure a model.

## Send a first message

Check the workspace shown by the message box. To work in another folder,
select **Add workspace**, then **Browse directories** or type the absolute path.
On Windows choose a folder on a fixed local drive, such as `D:\Projects\my-project`.
Select **New Session** to start there.

Start with a text-only message, such as “Explain how you can help me review a
project.” Send it and wait for the response to finish. The conversation appears
in history; reopening it shows its saved messages.

On Windows the agent can run PowerShell through a restricted pipe. Workspace
writes depend on the selected access mode. See [Windows platform limits](troubleshooting.md).

## Leave and return

Closing a browser tab leaves the service running. Run `rsi web` to return,
then reopen your conversation from history. You can also use the
[terminal interface](terminal.md) while Web is running. To stop the browser
listener, run `rsi web stop`. To disconnect all clients and stop the shared
Host, run `rsi host stop`.

Continue with [daily use](daily-use.md) once the first response succeeds.
