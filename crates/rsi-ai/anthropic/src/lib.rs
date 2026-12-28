//! Anthropic Messages deployment and bounded SSE translation.

#![deny(unsafe_code)]

use async_stream::try_stream;
use futures_util::StreamExt;
use http::{HeaderName, HeaderValue};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use rsi_ai_http_language::{
    Dialect, Effort, Factory, Input, protocol, stream_failure, unsupported,
};
use rsi_ai_protocol::{
    AiError, ContentDelta, ContentStart, DiscoveredModel, ErrorKind, FinishReason,
    LanguageEvent as Event, LanguageRequest, MessageContent, MessageRole, ProviderExtension,
    ResponseFormat, TokenUsage, ToolCallKind, ToolChoice, ToolDialect,
};
use rsi_ai_provider::LanguageAdapterStream;
use rsi_ai_transport::{
    HttpRequest, HttpTransport, JsonBase64Replacement, JsonRequestBody,
    MAX_PROVIDER_REQUEST_BODY_BYTES, SseStream, invalid_request_error, json_base64_body,
    transport_stream_error,
};
use rsi_credentials_protocol::SecretValue;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Provider plugin for an exact Anthropic deployment.
pub type AnthropicFactory = Factory<Messages>;

#[derive(Debug, Default)]
pub struct Messages;

const THINKING: &str = "anthropic.signed-thinking";

/// Lists the declared endpoint's models using the supplied credential.
///
/// # Errors
/// Returns a transport error or rejects a malformed or oversized catalog.
pub async fn discover_models(
    transport: &dyn HttpTransport,
    endpoint: &str,
    secret: &SecretValue,
) -> Result<Vec<DiscoveredModel>, AiError> {
    rsi_ai_http_language::discover_models::<Messages>(transport, endpoint, secret).await
}

impl Dialect for Messages {
    const FAMILY: &'static str = "anthropic";
    const PROTOCOL: &'static str = "anthropic-messages";
    const VERSION: &'static str = "v1";
    const KEY_HEADER: &'static str = "x-api-key";
    const ERROR_CODE_FIELDS: &'static [&'static str] = &["code", "type"];
    const TOOLS: ToolDialect = ToolDialect::Anthropic;

    fn route(root: &str, _model: &str) -> String {
        format!("{root}/messages")
    }
    fn configure(request: HttpRequest) -> Result<HttpRequest, AiError> {
        request
            .header(
                HeaderName::from_static("anthropic-version"),
                HeaderValue::from_static("2023-06-01"),
            )
            .map_err(invalid_request_error)
    }

    fn list_url(root: &str, cursor: Option<&str>) -> String {
        let mut url = format!("{root}/models?limit=1000");
        if let Some(after) = cursor {
            url.push_str("&after_id=");
            url.push_str(&utf8_percent_encode(after, NON_ALPHANUMERIC).to_string());
        }
        url
    }

    fn parse_models(
        bytes: &[u8],
        out: &mut Vec<DiscoveredModel>,
    ) -> Result<Option<String>, AiError> {
        #[derive(Deserialize)]
        struct Page {
            #[serde(deserialize_with = "rsi_ai_transport::model_rows")]
            data: Vec<Row>,
            has_more: bool,
            last_id: Option<String>,
        }
        #[derive(Deserialize)]
        struct Row {
            id: String,
            display_name: Option<String>,
            max_input_tokens: Option<u32>,
            max_tokens: Option<u32>,
        }
        let page: Page = rsi_ai_transport::model_page(bytes)
            .map_err(|_| protocol("invalid Anthropic catalog"))?;
        out.extend(page.data.into_iter().map(|row| DiscoveredModel {
            id: row.id,
            name: row.display_name,
            context_window_tokens: row.max_input_tokens,
            max_output_tokens: row.max_tokens,
        }));
        if page.has_more {
            Ok(Some(page.last_id.ok_or_else(|| {
                protocol("missing Anthropic continuation")
            })?))
        } else {
            Ok(None)
        }
    }

    fn check(request: &LanguageRequest) -> Result<(), AiError> {
        if request.settings().seed().is_some() {
            return Err(unsupported("Messages does not accept a seed"));
        }
        Ok(())
    }

    async fn body(input: Input<'_>) -> Result<JsonRequestBody, AiError> {
        let request = input.request;
        let cap = input
            .context
            .language_output_tokens(request)
            .unwrap_or(input.default_reserve);
        let mut system = Vec::new();
        let mut messages = Vec::new();
        let mut media = Vec::new();
        for message in request.messages() {
            let mut content = message_content(&input, message, messages.len(), &mut media).await?;
            let role = if message.role() == MessageRole::Assistant {
                "assistant"
            } else {
                "user"
            };
            if messages.is_empty()
                && matches!(message.role(), MessageRole::System | MessageRole::Developer)
            {
                system.extend(content);
            } else if !content.is_empty() {
                if message.role() == MessageRole::Assistant
                    && !input.context.tool_replay().is_empty()
                    && let Some(id) = message.content().iter().find_map(|part| match part {
                        MessageContent::ToolCall(call) => Some(&call.id),
                        _ => None,
                    })
                    && let Some(blocks) = input
                        .context
                        .tool_replay()
                        .iter()
                        .rev()
                        .find(|value| {
                            value.namespace() == THINKING
                                && value.version() == 1
                                && value.value()["id"] == *id
                        })
                        .and_then(|value| value.value()["blocks"].as_array())
                {
                    for block in blocks {
                        let offset = block["index"]
                            .as_u64()
                            .and_then(|index| usize::try_from(index).ok())
                            .filter(|index| *index <= content.len())
                            .ok_or_else(|| {
                                invalid_request_error("invalid signed thinking position")
                            })?;
                        content.insert(offset, block["block"].clone());
                    }
                }
                let mut row = json!({"role":role});
                row["content"] = Value::Array(content);
                messages.push(row);
            }
        }
        let mut body = json!({"stream":true,"model":input.model,"max_tokens":cap});
        body["messages"] = Value::Array(messages);
        if !system.is_empty() {
            body["system"] = Value::Array(system);
        }
        if !request.tools().is_empty() {
            body["tools"] = Value::Array(request.tools().iter().map(|tool|
                json!({"name":tool.name(),"description":tool.description(),"input_schema":tool.input_schema()})
            ).collect());
            body["tool_choice"] = match request.tool_choice() {
                ToolChoice::Auto => json!({"type":"auto"}),
                ToolChoice::Required => json!({"type":"any"}),
                ToolChoice::Specific(name) => json!({"type":"tool","name":name}),
                ToolChoice::None => json!({"type":"none"}),
            };
        }
        let settings = request.settings();
        if !settings.stop().is_empty() {
            body["stop_sequences"] = json!(settings.stop());
        }
        if let Some(v) = settings.temperature() {
            body["temperature"] = json!(v);
        }
        if let Some(v) = settings.top_p() {
            body["top_p"] = json!(v);
        }
        if let ResponseFormat::JsonSchema { schema, .. } = request.response_format() {
            body["output_config"] = json!({"format":{"type":"json_schema","schema":schema}});
        }
        match input.effort {
            Effort::Inherit => {}
            Effort::Disable => body["thinking"] = json!({"type":"disabled"}),
            Effort::Level(level) => {
                body["thinking"] = json!({"type":"adaptive"});
                body["output_config"]["effort"] = Value::String(level);
            }
        }
        json_base64_body(body, media, MAX_PROVIDER_REQUEST_BODY_BYTES)
            .map_err(invalid_request_error)
    }

    fn decode(stream: SseStream, _call_id: &str) -> LanguageAdapterStream {
        messages(stream)
    }
}

async fn message_content(
    input: &Input<'_>,
    message: &rsi_ai_protocol::Message,
    index: usize,
    media: &mut Vec<JsonBase64Replacement>,
) -> Result<Vec<Value>, AiError> {
    let mut content = Vec::with_capacity(message.content().len());
    for part in message.content() {
        let block = match part {
            MessageContent::Text { text } => json!({"type":"text","text":text}),
            MessageContent::File {
                file,
                local_execution,
            } => {
                json!({"type":"text","text":input.context.file_handle(file,*local_execution)})
            }
            MessageContent::Image(image) => {
                let bytes = input
                    .context
                    .resolve_media(image, input.abort.clone())
                    .await?;
                media.push(JsonBase64Replacement::new(
                    format!("/messages/{}/content/{}/source/data", index, content.len()),
                    "",
                    bytes,
                ));
                json!({"type":"image","source":{"type":"base64","media_type":image.mime_type(),"data":null}})
            }
            MessageContent::ToolCall(call) => {
                let args: Value = serde_json::from_str(&call.arguments)
                    .map_err(|_| invalid_request_error("invalid function arguments"))?;
                let mut wire = json!({"type":"tool_use","id":call.id,"name":call.name});
                wire["input"] = args;
                wire
            }
            MessageContent::ToolResult {
                call_id,
                content,
                is_error,
            } => {
                let blocks = content
                    .iter()
                    .map(|item| {
                        let MessageContent::Text { text } = item else {
                            unreachable!("admitted text result")
                        };
                        json!({"type":"text","text":text})
                    })
                    .collect::<Vec<_>>();
                let mut wire =
                    json!({"type":"tool_result","tool_use_id":call_id,"is_error":is_error});
                wire["content"] = Value::Array(blocks);
                wire
            }
            MessageContent::Reasoning { .. } => continue,
            MessageContent::Audio(_) => unreachable!("admitted modalities"),
        };
        content.push(block);
    }
    Ok(content)
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Frame {
    MessageStart {
        message: Start,
    },
    ContentBlockStart {
        index: u32,
        content_block: Block,
    },
    ContentBlockDelta {
        index: u32,
        delta: Delta,
    },
    ContentBlockStop {
        index: u32,
    },
    MessageDelta {
        delta: End,
        usage: Usage,
    },
    MessageStop,
    Ping,
    Error {
        error: Failure,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Deserialize)]
struct Failure {
    #[serde(rename = "type")]
    code: String,
}

fn failure(code: &str) -> AiError {
    let kind = match code {
        "api_error" | "overloaded_error" | "schema_enforcement_failed" => ErrorKind::Server,
        "rate_limit_error" => ErrorKind::RateLimited,
        "authentication_error" => ErrorKind::Authentication,
        "permission_error" => ErrorKind::Permission,
        "invalid_request_error" | "request_too_large" => ErrorKind::InvalidRequest,
        "not_found_error" => ErrorKind::NotFound,
        "timeout_error" => ErrorKind::Timeout,
        "billing_error" => ErrorKind::Quota,
        _ => ErrorKind::Protocol,
    };
    stream_failure(kind, code, "Anthropic stream failed")
}

#[derive(Deserialize)]
struct Start {
    usage: Usage,
}
#[derive(Deserialize)]
struct End {
    stop_reason: Option<String>,
}
#[derive(Deserialize)]
struct Usage {
    #[serde(rename = "input_tokens")]
    input: Option<u64>,
    #[serde(rename = "output_tokens")]
    output: u64,
    #[serde(rename = "cache_creation_input_tokens")]
    created: Option<u64>,
    #[serde(rename = "cache_read_input_tokens")]
    read: Option<u64>,
    output_tokens_details: Option<OutputDetails>,
}
#[derive(Deserialize)]
struct OutputDetails {
    thinking_tokens: Option<u64>,
}

impl Usage {
    fn update(&mut self, delta: Self) {
        self.input = delta.input.or(self.input);
        self.output = delta.output;
        self.read = delta.read.or(self.read);
        self.created = delta.created.or(self.created);
        if delta
            .output_tokens_details
            .as_ref()
            .is_some_and(|details| details.thinking_tokens.is_some())
        {
            self.output_tokens_details = delta.output_tokens_details;
        }
    }

    fn finish(self) -> Result<TokenUsage, AiError> {
        let input = self
            .input
            .and_then(|n| n.checked_add(self.read.unwrap_or(0)))
            .and_then(|n| n.checked_add(self.created.unwrap_or(0)))
            .ok_or_else(|| protocol("invalid Anthropic usage"))?;
        let thoughts = self
            .output_tokens_details
            .and_then(|details| details.thinking_tokens);
        TokenUsage::new(input, self.output, self.read, self.created, thoughts)
            .map_err(|_| protocol("invalid Anthropic usage"))
    }
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Block {
    Text {
        text: String,
    },
    Thinking {
        thinking: String,
        #[serde(default)]
        signature: String,
    },
    RedactedThinking {
        data: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Delta {
    #[serde(rename = "text_delta")]
    Text { text: String },
    #[serde(rename = "thinking_delta")]
    Thinking { thinking: String },
    #[serde(rename = "input_json_delta")]
    InputJson { partial_json: String },
    #[serde(rename = "signature_delta")]
    Signature { signature: String },
}

struct Thought {
    // A redacted block has an opaque payload instead of reasoning text.
    text: Option<String>,
    signature: String,
    open: bool,
}

/// A long, tool-free answer does not require a replay envelope.
#[derive(Default)]
struct Thinking {
    bytes: usize,
    blocks: BTreeMap<u32, Thought>,
}

impl Thinking {
    fn start(&mut self, index: u32, text: Option<&str>, signature: String) {
        self.bytes = self
            .bytes
            .saturating_add(text.map_or(0, str::len) + signature.len());
        let retain = self.bytes <= rsi_ai_protocol::MAX_EXTENSION_BYTES;
        self.blocks.insert(
            index,
            Thought {
                text: text.map(|s| if retain { s.to_owned() } else { String::new() }),
                signature: if retain { signature } else { String::new() },
                open: text.is_some(),
            },
        );
    }

    fn append(&mut self, index: u32, text: &str, signature: &str) -> Result<(), AiError> {
        let block = self
            .blocks
            .get_mut(&index)
            .filter(|block| block.open)
            .ok_or_else(|| protocol("unexpected Anthropic thinking delta"))?;
        self.bytes = self.bytes.saturating_add(text.len() + signature.len());
        if self.bytes <= rsi_ai_protocol::MAX_EXTENSION_BYTES {
            block
                .text
                .as_mut()
                .expect("open thinking block")
                .push_str(text);
            block.signature.push_str(signature);
        }
        Ok(())
    }

    fn finish(self, id: Option<&str>) -> Result<Option<ProviderExtension>, AiError> {
        if self.bytes > rsi_ai_protocol::MAX_EXTENSION_BYTES {
            return Err(protocol("oversized Anthropic tool continuation"));
        }
        let mut blocks = Vec::with_capacity(self.blocks.len());
        let mut skipped = 0;
        for (index, block) in self.blocks {
            if block.signature.is_empty() {
                skipped += 1;
                continue;
            }
            let mut item = json!({"index": index - skipped, "block":{}});
            if let Some(text) = block.text {
                item["block"]["type"] = json!("thinking");
                item["block"]["thinking"] = Value::String(text);
                item["block"]["signature"] = Value::String(block.signature);
            } else {
                item["block"]["type"] = json!("redacted_thinking");
                item["block"]["data"] = Value::String(block.signature);
            }
            blocks.push(item);
        }
        if blocks.is_empty() {
            return Ok(None);
        }
        let mut value = json!({"id":id});
        value["blocks"] = Value::Array(blocks);
        ProviderExtension::new(THINKING, 1, value)
            .map(Some)
            .map_err(|_| protocol("invalid Anthropic tool continuation"))
    }
}

fn messages(mut stream: SseStream) -> LanguageAdapterStream {
    Box::pin(try_stream! {
        let mut start = None;
        let mut end = None;
        let mut empty_tools = BTreeSet::new();
        let mut thinking = Thinking::default();
        let mut first_tool = None;
        while let Some(frame) = stream.next().await {
            let data = frame.map_err(transport_stream_error)?;
            let frame: Frame = serde_json::from_str(data.as_str()).map_err(|_| protocol("invalid Anthropic event"))?;
            drop(data);
            match frame {
                Frame::Ping | Frame::Unknown => {},
                Frame::Error { error } => Err(failure(&error.code))?,
                Frame::MessageStart {message} if start.is_none() => start = Some(message.usage),
                Frame::MessageStart {..} => Err(protocol("duplicate Anthropic start"))?,
                _ if start.is_none() => Err(protocol("missing Anthropic start"))?,
                _ if end.is_some() && !matches!(frame, Frame::MessageStop) => Err(protocol("unexpected Anthropic event after stop reason"))?,
                Frame::ContentBlockStart { index, content_block } => {
                    let (content, initial) = match content_block {
                        Block::Text {text} => (ContentStart::Text, ContentDelta::Text(text)),
                        Block::Thinking {thinking:text, signature} => {
                            thinking.start(index, Some(&text), signature);
                            (ContentStart::Reasoning, ContentDelta::Reasoning(text))
                        },
                        Block::RedactedThinking {data} => {
                            if data.is_empty() { Err(protocol("missing Anthropic redacted thinking"))?; }
                            thinking.start(index, None, data);
                            (ContentStart::Reasoning, ContentDelta::Reasoning("[Reasoning redacted]".into()))
                        }
                        Block::ToolUse {id,name,input} => {
                            first_tool.get_or_insert_with(|| id.clone());
                            let args = input.as_object().ok_or_else(|| protocol("invalid tool input"))?;
                            if args.is_empty() { empty_tools.insert(index); }
                            (ContentStart::ToolCall { id, name, kind:ToolCallKind::Function },
                                ContentDelta::ToolArguments(if args.is_empty() {String::new()} else {input.to_string()}))
                        }
                    };
                    yield Event::ContentStarted {index, content};
                    if !initial.parts().1.is_empty() { yield Event::ContentDelta {index, delta:initial}; }
                }
                Frame::ContentBlockDelta {index, delta} => {
                    let delta = match delta {
                        Delta::Text { text } => ContentDelta::Text(text),
                        Delta::Thinking { thinking:text } => {
                            thinking.append(index, &text, "")?;
                            ContentDelta::Reasoning(text)
                        },
                        Delta::InputJson { partial_json } => {
                            if !partial_json.is_empty() { empty_tools.remove(&index); }
                            ContentDelta::ToolArguments(partial_json)
                        }
                        Delta::Signature {signature} => {
                            thinking.append(index, "", &signature)?;
                            continue;
                        },
                    };
                    if !delta.parts().1.is_empty() {yield Event::ContentDelta {index,delta};}
                }
                Frame::ContentBlockStop {index} => {
                    if let Some(block) = thinking.blocks.get_mut(&index) { block.open = false; }
                    if empty_tools.remove(&index) {
                        yield Event::ContentDelta {index,delta:ContentDelta::ToolArguments("{}".into())};
                    }
                    yield Event::ContentFinished {index};
                }
                Frame::MessageDelta { delta, usage } => {
                    start.as_mut().expect("checked start").update(usage);
                    let Some(reason) = delta.stop_reason else { continue };
                    end = Some(match reason.as_str() {
                        "end_turn" | "stop_sequence" => FinishReason::Stop,
                        "max_tokens" | "model_context_window_exceeded" => FinishReason::MaxTokens,
                        "tool_use" => FinishReason::ToolCalls,
                        "refusal" => FinishReason::ContentFilter,
                        _ => Err(failure(&reason))?,
                    });
                }
                Frame::MessageStop => {
                    let reason = end.ok_or_else(|| protocol("missing Anthropic stop reason"))?;
                    let usage = start.expect("checked start").finish()?;
                    yield Event::Usage {usage};
                    let replay= if reason==FinishReason::ToolCalls {thinking.finish(first_tool.as_deref())?} else {None};
                    yield Event::Finished {reason,replay};
                    return;
                }
            }
        }
        Err(protocol("incomplete Anthropic stream"))?;
    })
}
