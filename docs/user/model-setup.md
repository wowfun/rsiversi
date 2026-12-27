# Configure a model

[简体中文](../i18n/zh-CN/user/model-setup.md)

Choose **Set up a model** in the Web welcome dialog, or open **Settings → Models**
at any time. With no providers, the DeepSeek form opens automatically. Otherwise
select **Add model provider** or **Edit**. A read-only connection needs
[configuration access](troubleshooting.md).

## Set up your first conversation

1. Choose a provider. Check **Base URL** before entering a key. For DeepSeek,
   the usual address is `https://api.deepseek.com`. Open **Advanced settings**
   to check the **Deployment name** and **Key name**. The deployment name
   must be unique. You can leave the key name at `default`.
2. Enter the **API key** if the Host has no saved key or environment key for
   this connection. Paste the key alone, without quotes or spaces.
3. Check the **Model ID**, **Context window** and **Max output tokens** against
   the provider's limits. You can enter whole numbers or use decimal suffixes.
   For example, `128K` means 128,000 tokens and `1M` means 1,000,000. The output
   limit must be smaller than the context window.
4. Leave **Set first model as default for new conversations** checked if you
   want that model. Select **Apply**. The Host saves the provider definition
   before it saves the key. If only the key write fails, check the credential
   status, enter the key again and apply the change.
5. Check **Default conversation model**. Selecting a model here saves the
   default automatically. Start a conversation and send a short message to test
   it. An existing conversation keeps its model. To switch it, use the model
   picker next to the message box.

For a relay or self-hosted server, choose **Add model provider → Custom model API**.
Match the API to your server's protocol. OpenAI Responses and OpenAI Chat
Completions allow a custom request path. Anthropic Messages and Gemini use the
API root. Check the base URL and model limits, then choose **Create provider**.

## Look up available models

**Fetch available models** asks the endpoint for a list. An entered key stays
in the form for saving. With an empty field the Host uses the selected key name.
For a long list, filter by model ID or choose **Show more models**. Selecting
an existing model takes you to its row and preserves your edits. You can also
add models manually.

## Change a key or diagnose a refusal

Choose **Replace API key** or **Clear API key**, then **Apply**. Connections
sharing that key name within the same provider family use the updated value.
The key status describes local availability. Only a remote request can establish
whether the provider accepts the key. Change an environment key in the Host
environment. The application does not import a repository `.env` file
automatically. Keep keys out of commands, screenshots and shared logs.

If the Host refuses the provider definition, check the model limits and any
explicit [DeepSeek output defaults](../../crates/rsi-ai/deepseek/README.md#generation-policy).
For errors after sending a message, see [troubleshooting](troubleshooting.md).

For transient errors, **Retry policy → Custom policy** lets you choose failure
types or add exact, case-sensitive provider error codes with **Add code**.
Only add codes your provider identifies as transient. Retrying a dispatched
request can incur another charge.
