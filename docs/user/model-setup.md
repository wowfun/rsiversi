# Configure a model

[简体中文](../i18n/zh-CN/user/model-setup.md)

Open **Settings → Models**. The first time you set up a provider, the
DeepSeek form opens automatically. Otherwise select **Add Provider** or
**Edit**. A read-only connection needs [configuration access](troubleshooting.md).

## Set up your first conversation

1. Choose the provider and give the connection a unique **Deployment Name**.
   Verify the **API Endpoint URL** before entering a key. For DeepSeek, the
   usual base URL is `https://api.deepseek.com`. Choose **Responses (stateless)**
   or **Chat Completions** to match the API your deployment supports. For an
   OpenAI-compatible provider, check its **Completions Path** too.
2. Leave **Key name** at `default` for the first connection. Enter the **API Key**
   if this connection needs one and the Host has no suitable saved or
   environment key.
3. Check the exact **Model ID**, **Context Window** and **Max Output** against the
   provider's limits. You can enter token counts as whole numbers or use
   decimal suffixes. For example, `128K` means 128,000 tokens and `1M` means
   1,000,000. The output limit must be smaller than the context window.
4. Leave **Set first model as default for new conversations** checked if you
   want that model. Select **Save Provider**. The Host accepts the definition
   before the form saves an entered key. Check the result for each action.
   If a key write fails after the provider was saved, enter the key again and
   choose **Save Key**.
5. Check **Default Conversation Model**. Choosing a deployment and model here
   saves the default automatically. Start a new conversation and send a short
   message to test the connection. An existing conversation keeps its model.
   To change it, use the model picker next to the message box.

## Look up available models

**Discover Models** asks the endpoint for a list. An entered key is used for
that request and cleared from the field. Enter it again to save it. With an
empty field the Host uses the selected key name. For a long list, filter by
model ID or choose **Show more models**. Selecting an existing model takes you
to its row and preserves your edits. You can also add models manually.

## Change a key or diagnose a refusal

**Save Key** updates just the named key. Connections sharing that key name
within the same provider family use the updated value. The key status describes
local availability. Only a remote request can establish whether the provider
accepts the key. **Clear Stored Key** removes a saved key. An environment key
must be changed in the Host environment. The application does not import a
repository `.env` file automatically. Keep keys out of commands, screenshots
and shared logs.

If the Host refuses the provider definition, check the model limits and any
explicit [DeepSeek output defaults](../../crates/rsi-ai/deepseek/README.md#generation-policy).
For errors after sending a message, see [troubleshooting](troubleshooting.md).
