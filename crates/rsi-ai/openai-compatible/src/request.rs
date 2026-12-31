//! Borrowed Chat Completions request projection. The wire shape is shared by buffered and media requests.

use std::borrow::Cow;

use rsi_ai_protocol::{
    AiError, LanguageRequest, Message, MessageContent, MessageRole, ResponseFormat, ToolChoice,
    ToolDefinition,
};
use rsi_ai_provider::{AbortSignal, PrepareContext};
use rsi_ai_transport::{
    JsonBase64Replacement, JsonRequestBody, MAX_PROVIDER_REQUEST_BODY_BYTES, invalid_request_error,
    json_base64_body,
};
use serde::{Serialize, Serializer};
use serde_json::Value;

use super::{ChatCompletionsConfig, DeveloperMessageRole, unsupported};

#[derive(Serialize)]
struct Request<'a> {
    model: &'a str,
    messages: Vec<ChatMessage<'a>>,
    stream: bool,
    stream_options: StreamOptions,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<i64>,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    stop: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<Thinking>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'a str>,
    #[serde(flatten)]
    functions: Option<Functions<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<Format<'a>>,
}

#[derive(Serialize)]
struct Functions<'a> {
    #[serde(serialize_with = "serialize_tools")]
    tools: &'a [ToolDefinition],
    #[serde(serialize_with = "serialize_choice")]
    tool_choice: &'a ToolChoice,
}

#[derive(Serialize)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(Serialize)]
struct Thinking {
    r#type: &'static str,
}

#[derive(Serialize)]
#[serde(tag = "type", rename = "json_schema")]
struct Format<'a> {
    json_schema: ResponseSchema<'a>,
}

#[derive(Serialize)]
struct ResponseSchema<'a> {
    name: &'a str,
    description: Option<&'a str>,
    schema: &'a Value,
    strict: bool,
}

#[derive(Serialize)]
#[serde(tag = "role", rename_all = "lowercase")]
enum ChatMessage<'a> {
    System {
        content: Vec<Input<'a>>,
    },
    Developer {
        content: Vec<Input<'a>>,
    },
    User {
        content: Vec<Input<'a>>,
    },
    Assistant {
        content: Option<Cow<'a, str>>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<Call<'a>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reasoning_content: Option<Cow<'a, str>>,
    },
    Tool {
        content: Cow<'a, str>,
        tool_call_id: &'a str,
    },
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Input<'a> {
    Text { text: Cow<'a, str> },
    ImageUrl { image_url: ImageSlot },
}

#[derive(Serialize)]
struct ImageSlot {
    url: (),
}

#[derive(Serialize)]
struct Call<'a> {
    id: &'a str,
    r#type: &'static str,
    function: Invocation<'a>,
}

#[derive(Serialize)]
struct Invocation<'a> {
    name: &'a str,
    arguments: &'a str,
}

#[derive(Serialize)]
#[serde(tag = "type", rename = "function")]
struct Function<T> {
    function: T,
}

fn serialize_tools<S: Serializer>(
    tools: &[ToolDefinition],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct Declaration<'a> {
        name: &'a str,
        description: &'a str,
        parameters: &'a Value,
    }

    serializer.collect_seq(tools.iter().map(|tool| Function {
        function: Declaration {
            name: tool.name(),
            description: tool.description(),
            parameters: tool.input_schema(),
        },
    }))
}

fn serialize_choice<S: Serializer>(choice: &ToolChoice, serializer: S) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct Named<'a> {
        name: &'a str,
    }
    match choice {
        ToolChoice::Auto => serializer.serialize_str("auto"),
        ToolChoice::None => serializer.serialize_str("none"),
        ToolChoice::Required => serializer.serialize_str("required"),
        ToolChoice::Specific(name) => Function {
            function: Named { name },
        }
        .serialize(serializer),
    }
}

pub(super) async fn build_request_body(
    ctx: &PrepareContext,
    model: &str,
    request: &LanguageRequest,
    abort: &AbortSignal,
    config: &ChatCompletionsConfig,
) -> Result<JsonRequestBody, AiError> {
    let mut history = History {
        ctx,
        abort,
        developer_role: config.developer_role,
        media: Vec::new(),
    };
    let messages = history.project(request.messages()).await?;
    let settings = request.settings();
    let level = config.catalog.selected(model, request);
    let thinking =
        level
            .zip(config.disabled_reasoning_alias.as_ref())
            .map(|(selected, disabled)| Thinking {
                r#type: if selected == disabled {
                    "disabled"
                } else {
                    "enabled"
                },
            });
    let reasoning_effort = level
        .filter(|level| config.disabled_reasoning_alias.as_ref() != Some(level))
        .and_then(|level| config.catalog.api_value(model, level));
    let response_format = match request.response_format() {
        ResponseFormat::Text => None,
        ResponseFormat::JsonSchema {
            name,
            description,
            schema,
            strict,
        } => Some(Format {
            json_schema: ResponseSchema {
                name,
                description: description.as_deref(),
                schema,
                strict: *strict,
            },
        }),
    };
    let body = Request {
        model,
        messages,
        stream: true,
        stream_options: StreamOptions {
            include_usage: true,
        },
        max_tokens: ctx.language_output_tokens(request),
        temperature: settings.temperature(),
        top_p: settings.top_p(),
        seed: settings.seed(),
        stop: settings.stop(),
        thinking,
        reasoning_effort,
        functions: (!request.tools().is_empty()).then(|| Functions {
            tools: request.tools(),
            tool_choice: request.tool_choice(),
        }),
        response_format,
    };
    if history.media.is_empty() {
        return JsonRequestBody::encode(&body, MAX_PROVIDER_REQUEST_BODY_BYTES)
            .map_err(invalid_request_error);
    }
    let template = serde_json::to_value(body).map_err(invalid_request_error)?;
    json_base64_body(&template, history.media, MAX_PROVIDER_REQUEST_BODY_BYTES)
        .map_err(invalid_request_error)
}

struct History<'a> {
    ctx: &'a PrepareContext,
    abort: &'a AbortSignal,
    developer_role: DeveloperMessageRole,
    media: Vec<JsonBase64Replacement>,
}

impl History<'_> {
    async fn project<'a>(
        &mut self,
        source: &'a [Message],
    ) -> Result<Vec<ChatMessage<'a>>, AiError> {
        let mut messages = Vec::with_capacity(source.len());
        for group in
            source.chunk_by(|a, b| a.role() == MessageRole::Tool && b.role() == MessageRole::Tool)
        {
            let message = &group[0];
            match message.role() {
                MessageRole::Assistant => messages.push(assistant(message)?),
                MessageRole::Tool => {
                    // Tool replies stay adjacent even when they include images.
                    let first_image = messages.len() + group.len();
                    let mut images = Vec::new();
                    for reply in group {
                        let (tool, user) =
                            self.tool_result(reply, first_image + images.len()).await?;
                        messages.push(tool);
                        if let Some(image) = user {
                            images.push(image);
                        }
                    }
                    messages.extend(images);
                }
                _ => messages.push(self.input(message, messages.len()).await?),
            }
        }
        Ok(messages)
    }

    async fn push_image(
        &mut self,
        image: &rsi_ai_protocol::MediaDescriptor,
        message: usize,
        content: &mut Vec<Input<'_>>,
    ) -> Result<(), AiError> {
        let bytes = self.ctx.resolve_media(image, self.abort.clone()).await?;
        self.media.push(JsonBase64Replacement::new(
            format!(
                "/messages/{message}/content/{}/image_url/url",
                content.len()
            ),
            format!("data:{};base64,", image.mime_type()),
            bytes,
        ));
        content.push(Input::ImageUrl {
            image_url: ImageSlot { url: () },
        });
        Ok(())
    }

    async fn input<'a>(
        &mut self,
        message: &'a Message,
        index: usize,
    ) -> Result<ChatMessage<'a>, AiError> {
        let mut content = Vec::with_capacity(message.content().len());
        for part in message.content() {
            match part {
                MessageContent::Text { text } => content.push(Input::Text {
                    text: Cow::Borrowed(text),
                }),
                MessageContent::File {
                    file,
                    local_execution,
                } => content.push(Input::Text {
                    text: Cow::Owned(self.ctx.file_handle(file, *local_execution)),
                }),
                MessageContent::Image(image) if message.role() == MessageRole::User => {
                    self.push_image(image, index, &mut content).await?;
                }
                MessageContent::Image(_) | MessageContent::Audio(_) => {
                    return Err(unsupported(
                        "this Chat Completions deployment does not support the requested media input",
                    ));
                }
                _ => unreachable!("role validation"),
            }
        }
        Ok(match message.role() {
            MessageRole::User => ChatMessage::User { content },
            MessageRole::Developer
                if matches!(self.developer_role, DeveloperMessageRole::Developer) =>
            {
                ChatMessage::Developer { content }
            }
            MessageRole::Developer | MessageRole::System => ChatMessage::System { content },
            _ => unreachable!("Tool and assistant messages handled separately"),
        })
    }

    async fn tool_result<'a>(
        &mut self,
        message: &'a Message,
        image_message_index: usize,
    ) -> Result<(ChatMessage<'a>, Option<ChatMessage<'a>>), AiError> {
        let MessageContent::ToolResult {
            call_id, content, ..
        } = &message.content()[0]
        else {
            unreachable!("tool message validation")
        };
        let mut text = Cow::Borrowed("");
        let mut images = Vec::new();
        for block in content {
            match block {
                MessageContent::Text { text: value } => text += value.as_str(),
                MessageContent::Image(image) => images.push(image),
                MessageContent::Audio(_) => {
                    return Err(unsupported("Chat Completions tool results require text"));
                }
                _ => unreachable!("tool result validation"),
            }
        }
        let tool = ChatMessage::Tool {
            content: text,
            tool_call_id: call_id,
        };
        if images.is_empty() {
            return Ok((tool, None));
        }
        let mut content = Vec::with_capacity(images.len());
        for image in images {
            self.push_image(image, image_message_index, &mut content)
                .await?;
        }
        Ok((tool, Some(ChatMessage::User { content })))
    }
}

fn assistant(message: &Message) -> Result<ChatMessage<'_>, AiError> {
    let mut text = Cow::Borrowed("");
    let mut calls = Vec::new();
    for block in message.content() {
        match block {
            MessageContent::Text { text: value } => text += value.as_str(),
            MessageContent::Reasoning { .. } => {}
            MessageContent::ToolCall(call) => calls.push(Call {
                id: &call.id,
                r#type: "function",
                function: Invocation {
                    name: &call.name,
                    arguments: &call.arguments,
                },
            }),
            MessageContent::Image(_) | MessageContent::Audio(_) => {
                return Err(unsupported(
                    "Chat Completions assistant history cannot contain media",
                ));
            }
            _ => unreachable!("role validation"),
        }
    }
    let mut reasoning = Cow::Borrowed("");
    if !calls.is_empty() {
        for block in message.content() {
            if let MessageContent::Reasoning { text, .. } = block {
                reasoning += text.as_str();
            }
        }
    }
    Ok(ChatMessage::Assistant {
        content: (!text.is_empty()).then_some(text),
        reasoning_content: (!reasoning.is_empty()).then_some(reasoning),
        tool_calls: calls,
    })
}

#[cfg(test)]
mod request_body_tests {
    use super::*;
    use http::Method;
    use rsi_ai_protocol::{LanguageSettings, ToolCall, ToolCallKind};
    use rsi_ai_testkit::language_context;
    use rsi_ai_transport::HttpRequest;
    use serde_json::json;

    #[tokio::test]
    async fn text_request_preserves_compact_order_fragment_joins_and_tool_forms() {
        let text = |s: &str| MessageContent::Text { text: s.into() };
        let thought = |s: &str| MessageContent::Reasoning {
            text: s.into(),
            evidence: None,
        };
        let schema = json!({"type":"object","properties":{"path":{"type":"string"}}});
        let request = LanguageRequest::new(vec![
            Message::user(vec![text("hello"), text("界")]).unwrap(),
            Message::assistant(vec![thought("omit"), text("yes"), text("!")]).unwrap(),
            Message::assistant(vec![
                thought("first"),
                thought("\nsecond"),
                MessageContent::ToolCall(ToolCall {
                    id: "ref-1".into(),
                    name: "read".into(),
                    arguments: r#"{"path":"a"}"#.into(),
                    kind: ToolCallKind::Function,
                }),
            ])
            .unwrap(),
            Message::tool_result("ref-1", vec![text("ok"), text("\t\"")], false).unwrap(),
        ])
        .unwrap()
        .with_tools(
            vec![ToolDefinition::new("read", "a\nb", schema.clone()).unwrap()],
            ToolChoice::Specific("read".into()),
        )
        .unwrap()
        .with_settings(
            LanguageSettings::default()
                .with_seed(-5)
                .with_stop(vec!["stop".into()])
                .unwrap(),
        )
        .unwrap();
        let ctx = language_context("chat", "compatible", "m", None, None);
        let config = ChatCompletionsConfig::new("https://provider.invalid").unwrap();
        let body = build_request_body(
            &ctx,
            "m",
            &request,
            &rsi_ai_provider::AbortSignal::new(),
            &config,
        )
        .await
        .unwrap();
        let bytes = HttpRequest::new(Method::POST, "https://provider.invalid")
            .unwrap()
            .json_body(body)
            .take_json_bytes()
            .await
            .unwrap();
        let expected = json!({
            "model":"m",
            "messages":[
                {"role":"user","content":[{"type":"text","text":"hello"},{"type":"text","text":"界"}]},
                {"role":"assistant","content":"yes!"},
                {"role":"assistant","content":null,"tool_calls":[{"id":"ref-1","type":"function","function":{"name":"read","arguments":"{\"path\":\"a\"}"}}],"reasoning_content":"first\nsecond"},
                {"role":"tool","content":"ok\t\"","tool_call_id":"ref-1"}
            ],
            "stream":true,"stream_options":{"include_usage":true},
            "seed":-5,"stop":["stop"],
            "tools":[{"type":"function","function":{"name":"read","description":"a\nb","parameters":schema}}],
            "tool_choice":{"type":"function","function":{"name":"read"}}
        });
        assert_eq!(bytes.as_ref(), serde_json::to_vec(&expected).unwrap());
    }
}
