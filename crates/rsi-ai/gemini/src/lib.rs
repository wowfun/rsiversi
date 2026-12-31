//! Gemini content generation, functions and bounded SSE decoding.

#![deny(unsafe_code)]

use async_stream::try_stream;
use futures_util::StreamExt;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use rsi_ai_http_language::{Dialect, Effort, Factory, Input, protocol, stream_failure};
use rsi_ai_protocol::{
    AiError, ContentDelta, ContentStart, DiscoveredModel, ErrorKind, FinishReason,
    LanguageEvent as Event, MessageContent, MessageRole, ProviderExtension, ResponseFormat,
    TokenUsage, ToolCallKind, ToolChoice, ToolDialect,
};
use rsi_ai_provider::LanguageAdapterStream;
use rsi_ai_transport::{
    HttpTransport, JsonBase64Replacement, JsonRequestBody, MAX_PROVIDER_REQUEST_BODY_BYTES,
    SseStream, invalid_request_error, json_base64_body, transport_stream_error,
};
use rsi_credentials_protocol::SecretValue;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Provider plugin for one Gemini deployment.
pub type GeminiFactory = Factory<GenerateContent>;

#[derive(Debug, Default)]
pub struct GenerateContent;
const SIGNATURES: &str = "gemini.function-signatures";

/// Lists models supporting content generation.
///
/// # Errors
/// Returns a transport error or rejects a malformed or oversized catalog.
pub async fn discover_models(
    transport: &dyn HttpTransport,
    endpoint: &str,
    secret: &SecretValue,
) -> Result<Vec<DiscoveredModel>, AiError> {
    rsi_ai_http_language::discover_models::<GenerateContent>(transport, endpoint, secret).await
}

impl Dialect for GenerateContent {
    type Correlation = (String, BTreeSet<String>);
    const FAMILY: &'static str = "gemini";
    const PROTOCOL: &'static str = "google-generative-ai";
    const VERSION: &'static str = "v1beta";
    const KEY_HEADER: &'static str = "x-goog-api-key";
    const ERROR_CODE_FIELDS: &'static [&'static str] = &["code", "status"];
    const TOOLS: ToolDialect = ToolDialect::Gemini;
    const FIXED_LEVELS: Option<&'static [&'static str]> =
        Some(&["minimal", "low", "medium", "high", "xhigh"]);

    fn route(root: &str, model: &str) -> String {
        const PATH: &percent_encoding::AsciiSet =
            &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_');
        let id = utf8_percent_encode(model, PATH);
        format!("{root}/models/{id}:streamGenerateContent?alt=sse")
    }

    fn list_url(root: &str, cursor: Option<&str>) -> String {
        let mut url = format!("{root}/models?pageSize=1000");
        if let Some(token) = cursor {
            url.push_str("&pageToken=");
            url.push_str(&utf8_percent_encode(token, NON_ALPHANUMERIC).to_string());
        }
        url
    }

    fn parse_models(
        bytes: &[u8],
        out: &mut Vec<DiscoveredModel>,
    ) -> Result<Option<String>, AiError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Page {
            #[serde(deserialize_with = "rsi_ai_transport::model_rows")]
            models: Vec<Row>,
            next_page_token: Option<String>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Row {
            name: Option<String>,
            display_name: Option<String>,
            input_token_limit: Option<u32>,
            output_token_limit: Option<u32>,
            supported_generation_methods: Option<Vec<String>>,
        }
        let page: Page =
            rsi_ai_transport::model_page(bytes).map_err(|_| protocol("invalid Gemini catalog"))?;
        for row in page.models {
            let Some(mut id) = row.name else { continue };
            if row
                .supported_generation_methods
                .is_some_and(|methods| !methods.iter().any(|method| method == "generateContent"))
            {
                continue;
            }
            if id.starts_with("models/") {
                id.drain(.."models/".len());
            }
            if id.is_empty() {
                continue;
            }
            out.push(DiscoveredModel {
                id,
                name: row.display_name,
                context_window_tokens: row.input_token_limit,
                max_output_tokens: row.output_token_limit,
            });
        }
        Ok(page.next_page_token)
    }

    async fn body(input: Input<'_>) -> Result<(JsonRequestBody, Self::Correlation), AiError> {
        let scope = if input.request.tools().is_empty() {
            String::new()
        } else {
            input.context.snapshot().call_id.clone()
        };
        let (body, ids) = body(input).await?;
        Ok((body, (scope, ids)))
    }
    fn decode(stream: SseStream, (scope, ids): Self::Correlation) -> LanguageAdapterStream {
        generate(stream, scope, ids)
    }
}

async fn body(input: Input<'_>) -> Result<(JsonRequestBody, BTreeSet<String>), AiError> {
    let request = input.request;
    let mut media = Vec::new();
    let (mut body, ids) = contents(&input, &mut media).await?;
    if !request.tools().is_empty() {
        let declarations = request.tools().iter().map(|tool|
            json!({"name":tool.name(),"description":tool.description(),"parametersJsonSchema":tool.input_schema()})
        ).collect();
        let mut tools = json!({});
        tools["functionDeclarations"] = Value::Array(declarations);
        body["tools"] = Value::Array(vec![tools]);
        body["toolConfig"]["functionCallingConfig"] = match request.tool_choice() {
            ToolChoice::Auto => json!({"mode":"AUTO"}),
            ToolChoice::Required => json!({"mode":"ANY"}),
            ToolChoice::Specific(name) => json!({"mode":"ANY","allowedFunctionNames":[name]}),
            ToolChoice::None => json!({"mode":"NONE"}),
        };
    }
    let settings = request.settings();
    let mut generation = Map::new();
    if let Some(v) = input.context.language_output_tokens(request) {
        generation.insert("maxOutputTokens".into(), json!(v));
    }
    if let Some(v) = settings.temperature() {
        generation.insert("temperature".into(), json!(v));
    }
    if let Some(v) = settings.top_p() {
        generation.insert("topP".into(), json!(v));
    }
    if let Some(v) = settings.seed() {
        generation.insert("seed".into(), json!(v));
    }
    if !settings.stop().is_empty() {
        generation.insert("stopSequences".into(), json!(settings.stop()));
    }
    if let ResponseFormat::JsonSchema { schema, .. } = request.response_format() {
        generation.insert("responseMimeType".into(), json!("application/json"));
        generation.insert("responseJsonSchema".into(), schema.clone());
    }
    if let Effort::Level(level) = input.effort {
        generation.insert(
            "thinkingConfig".into(),
            json!({"thinkingLevel":level.to_ascii_uppercase(),"includeThoughts":true}),
        );
    }
    if !generation.is_empty() {
        body["generationConfig"] = Value::Object(generation);
    }
    let body = json_base64_body(&body, media, MAX_PROVIDER_REQUEST_BODY_BYTES)
        .map_err(invalid_request_error)?;
    Ok((body, ids))
}

fn function_output(content: &[MessageContent]) -> String {
    let mut output = String::new();
    for block in content {
        let MessageContent::Text { text } = block else {
            unreachable!("admitted text result")
        };
        if !output.is_empty() {
            output.push('\n');
        }
        output.push_str(text);
    }
    output
}

async fn contents(
    input: &Input<'_>,
    media: &mut Vec<JsonBase64Replacement>,
) -> Result<(Value, BTreeSet<String>), AiError> {
    let request = input.request;
    let mut system = Vec::new();
    let mut contents: Vec<Value> = Vec::new();
    let mut calls = BTreeMap::new();
    let mut results = false;
    for message in request.messages() {
        let mut parts = Vec::with_capacity(message.content().len());
        let role = if message.role() == MessageRole::Assistant {
            "model"
        } else {
            "user"
        };
        for part in message.content() {
            let wire = match part {
                MessageContent::Text { text } => json!({"text":text}),
                MessageContent::File {
                    file,
                    local_execution,
                } => json!({"text":input.context.file_handle(file,*local_execution)}),
                MessageContent::Image(image) => {
                    let bytes = input
                        .context
                        .resolve_media(image, input.abort.clone())
                        .await?;
                    media.push(JsonBase64Replacement::new(
                        format!(
                            "/contents/{}/parts/{}/inlineData/data",
                            contents.len(),
                            parts.len()
                        ),
                        "",
                        bytes,
                    ));
                    json!({"inlineData":{"mimeType":image.mime_type(),"data":null}})
                }
                MessageContent::ToolCall(call) => {
                    let args: Value = serde_json::from_str(&call.arguments)
                        .map_err(|_| invalid_request_error("invalid Gemini function arguments"))?;
                    let mut wire = json!({"functionCall":{"name":call.name,"id":call.id}});
                    wire["functionCall"]["args"] = args;
                    calls.insert(&call.id, &call.name);
                    if let Some(signature) =
                        input.context.tool_replay().iter().rev().find_map(|replay| {
                            (replay.namespace() == SIGNATURES && replay.version() == 1)
                                .then(|| replay.value().get(&call.id).and_then(Value::as_str))
                                .flatten()
                        })
                    {
                        wire["thoughtSignature"] = Value::String(signature.into());
                    }
                    wire
                }
                MessageContent::ToolResult {
                    call_id,
                    content,
                    is_error,
                } => {
                    let name = calls.get(call_id).expect("validated call/result pair");
                    let mut wire =
                        json!({"functionResponse":{"name":name,"id":call_id,"response":{}}});
                    wire["functionResponse"]["response"]
                        [if *is_error { "error" } else { "output" }] =
                        Value::String(function_output(content));
                    wire
                }
                MessageContent::Reasoning { .. } => continue,
                MessageContent::Audio(_) => unreachable!("admitted modalities"),
            };
            parts.push(wire);
        }
        if contents.is_empty()
            && matches!(message.role(), MessageRole::System | MessageRole::Developer)
        {
            system.extend(parts);
        } else if !parts.is_empty() {
            if results && message.role() == MessageRole::Tool {
                contents.last_mut().expect("previous function results")["parts"]
                    .as_array_mut()
                    .expect("constructed parts")
                    .append(&mut parts);
            } else {
                let mut row = json!({"role":role});
                row["parts"] = Value::Array(parts);
                contents.push(row);
            }
        }
        results = message.role() == MessageRole::Tool;
    }
    let mut body = json!({});
    body["contents"] = Value::Array(contents);
    if !system.is_empty() {
        body["systemInstruction"]["parts"] = Value::Array(system);
    }
    Ok((body, calls.into_keys().cloned().collect()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Frame {
    #[serde(default)]
    candidates: Vec<Candidate>,
    usage_metadata: Option<Usage>,
    prompt_feedback: Option<Feedback>,
    error: Option<Failure>,
}

#[derive(Deserialize)]
struct Failure {
    status: String,
}

fn failure(code: &str) -> AiError {
    let kind = match code {
        "INTERNAL" | "UNAVAILABLE" | "MALFORMED_RESPONSE" => ErrorKind::Server,
        "RESOURCE_EXHAUSTED" => ErrorKind::RateLimited,
        "UNAUTHENTICATED" => ErrorKind::Authentication,
        "PERMISSION_DENIED" => ErrorKind::Permission,
        "INVALID_ARGUMENT" => ErrorKind::InvalidRequest,
        "NOT_FOUND" => ErrorKind::NotFound,
        "DEADLINE_EXCEEDED" => ErrorKind::Timeout,
        _ => ErrorKind::Protocol,
    };
    stream_failure(kind, code, "unsuccessful Gemini generation")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Feedback {
    block_reason: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Candidate {
    content: Option<Content>,
    finish_reason: Option<String>,
}
#[derive(Deserialize)]
struct Content {
    #[serde(default)]
    parts: Vec<Part>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Part {
    text: Option<String>,
    #[serde(default)]
    thought: bool,
    function_call: Option<Function>,
    thought_signature: Option<String>,
}
#[derive(Deserialize)]
struct Function {
    id: Option<String>,
    name: String,
    args: Option<Value>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Usage {
    #[serde(rename = "promptTokenCount")]
    prompt: u64,
    #[serde(default)]
    #[serde(rename = "candidatesTokenCount")]
    candidates: u64,
    #[serde(rename = "cachedContentTokenCount")]
    cached: Option<u64>,
    #[serde(rename = "thoughtsTokenCount")]
    thoughts: Option<u64>,
}

fn generate(
    mut stream: SseStream,
    scope: String,
    prior: BTreeSet<String>,
) -> LanguageAdapterStream {
    Box::pin(try_stream! {
        let mut fallback = (0u64..).map(|serial| {
            let id = format!("gemini-{scope}-{serial}");
            if id.len() > rsi_ai_protocol::MAX_ID_BYTES { format!("gemini-{serial}") } else { id }
        });
        let mut index = 0;
        let mut open = None;
        let mut signatures = Map::new();
        let mut signature_bytes = 0;
        let mut usage = None;
        let mut finish = None;
        while let Some(data) = stream.next().await {
            let data = data.map_err(transport_stream_error)?;
            let frame: Frame = serde_json::from_str(data.as_str()).map_err(|_| protocol("invalid Gemini response"))?;
            drop(data);
            if let Some(error) = frame.error {
                Err(failure(&error.status))?;
            }
            if frame.candidates.len() > 1 {
                Err(protocol("Gemini requires a single successful candidate"))?;
            }
            if let Some(counts) = frame.usage_metadata { usage = Some(counts); }
            if frame.prompt_feedback.is_some_and(|p| p.block_reason.is_some()) { finish = Some(FinishReason::ContentFilter); }
            let Some(candidate) = frame.candidates.into_iter().next() else {continue};
            if finish.is_some() { Err(protocol("Gemini content after completion"))?; }
            if let Some(content) = candidate.content {
                for part in content.parts {
                    let has_text = part.text.is_some();
                    if let Some(text) = part.text.filter(|text| !text.is_empty()) {
                        if open != Some(part.thought) {
                            if open.is_some() {yield Event::ContentFinished {index}; index+=1;}
                            open = Some(part.thought);
                            yield Event::ContentStarted {index,content:if part.thought {ContentStart::Reasoning} else {ContentStart::Text}};
                        }
                        yield Event::ContentDelta {index,delta:if part.thought {ContentDelta::Reasoning(text)} else {ContentDelta::Text(text)}};
                    }
                    if let Some(call) = part.function_call {
                        if open.take().is_some() {yield Event::ContentFinished {index}; index+=1;}
                        let available = |id:&String| !prior.contains(id) && !signatures.contains_key(id);
                        let id = if let Some(id) = call.id.filter(|id| !id.is_empty()) {
                            if !available(&id) { Err(protocol("repeated Gemini function ID"))?; }
                            id
                        } else {
                            fallback.find(available).expect("finite conversation and response")
                        };
                        if signatures.len() >= rsi_ai_protocol::MAX_CONTENT_BLOCKS || id.len() > rsi_ai_protocol::MAX_ID_BYTES {
                            Err(protocol("oversized Gemini function identities"))?;
                        }
                        let signature = if let Some(signature) = part.thought_signature.filter(|s| !s.is_empty()) {
                            signature_bytes += signature.len();
                            if signature_bytes > rsi_ai_protocol::MAX_EXTENSION_BYTES {
                                Err(protocol("oversized Gemini signatures"))?;
                            }
                            Value::String(signature)
                        } else { Value::Null };
                        // Unsigned calls also reserve their IDs until the response is complete.
                        signatures.insert(id.clone(), signature);
                        let args = match call.args {
                            Some(args @ Value::Object(_)) => args.to_string(),
                            None => "{}".to_owned(),
                            _ => Err(protocol("invalid Gemini function arguments"))?,
                        };
                        yield Event::ContentStarted {index,content:ContentStart::ToolCall {id,name:call.name,kind:ToolCallKind::Function}};
                        yield Event::ContentDelta {index,delta:ContentDelta::ToolArguments(args)};
                        yield Event::ContentFinished {index};
                        index+=1;
                    } else if !has_text { Err(protocol("unsupported Gemini response part"))?; }
                }
            }
            if let Some(reason) = candidate.finish_reason {
                finish = Some(match reason.as_str() {
                    "STOP" if !signatures.is_empty() => FinishReason::ToolCalls,
                    "STOP" => FinishReason::Stop,
                    "MAX_TOKENS" => FinishReason::MaxTokens,
                    "SAFETY"|"RECITATION"|"BLOCKLIST"|"PROHIBITED_CONTENT"|"SPII" => FinishReason::ContentFilter,
                    _ => Err(failure(&reason))?,
                });
            }
        }
        let reason = finish.ok_or_else(|| protocol("incomplete Gemini stream"))?;
        if open.is_some() {yield Event::ContentFinished {index};}
        if let Some(counts) = usage {
            let output = counts.candidates.checked_add(counts.thoughts.unwrap_or(0))
                .ok_or_else(|| protocol("invalid Gemini usage"))?;
            let usage = TokenUsage::new(counts.prompt,output,counts.cached,None,
                counts.thoughts).map_err(|_| protocol("invalid Gemini usage"))?;
            yield Event::Usage {usage};
        }
        signatures.retain(|_, value| !value.is_null());
        let replay = if reason != FinishReason::ToolCalls || signatures.is_empty() {None} else {
            Some(ProviderExtension::new(SIGNATURES,1,Value::Object(signatures)).map_err(|_| protocol("invalid Gemini signatures"))?)
        };
        yield Event::Finished {reason,replay};
    })
}
