//! Native, non-streaming Responses transport for the local OpenCode gateway.
//! The agent still owns conversation history; native output items are retained
//! alongside display text so reasoning IDs and encrypted signatures survive replay.
use crate::{
    agent::MessagesClient,
    api::{ApiError, ContentBlock, MessagesRequest, MessagesResponse, Role, TextBlock, Usage},
    tools::ToolDefinition,
};
use reqwest::{Client, Url, header};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::time::Duration;

const NATIVE_ITEM: &str = "__hey_ben_responses_item";

/// Native Responses declarations, not Anthropic tool objects or Chat Completions
/// wrappers. Deliberately NOT attached to requests until #10 supports the full
/// call/output round-trip. Non-strict preserves ordinary optional serde fields;
/// typed dispatch still validates arguments locally.
pub fn function_tool_declarations<'a>(
    tools: impl IntoIterator<Item = &'a ToolDefinition>,
) -> Vec<Value> {
    tools
        .into_iter()
        .map(|tool| {
            json!({
                "type": "function",
                "name": tool.name,
                "description": tool.description,
                "parameters": tool.input_schema,
                "strict": false,
            })
        })
        .collect()
}

/// No Debug implementation: the HTTP client contains a sensitive credential.
pub struct ResponsesClient {
    http: Client,
    responses_url: Url,
}

impl ResponsesClient {
    /// `base_url` is a trusted API root, for example `http://127.0.0.1:8787/v1`.
    /// Credentials are sent to that server, but never to a redirect target.
    pub fn new(api_key: &str, base_url: &str) -> Result<Self, ApiError> {
        if api_key.trim().is_empty() {
            return Err(ApiError::Configuration("API key must not be empty"));
        }
        let mut responses_url = Url::parse(base_url).map_err(|_| {
            ApiError::Configuration("Responses base URL must be an absolute HTTP URL")
        })?;
        if !matches!(responses_url.scheme(), "http" | "https")
            || responses_url.host_str().is_none()
            || !responses_url.username().is_empty()
            || responses_url.password().is_some()
            || responses_url.query().is_some()
            || responses_url.fragment().is_some()
        {
            return Err(ApiError::Configuration(
                "Responses base URL must use HTTP(S), without credentials, query, or fragment",
            ));
        }
        responses_url.set_path(&format!(
            "{}/responses",
            responses_url.path().trim_end_matches('/')
        ));
        let mut authorization = header::HeaderValue::from_str(&format!("Bearer {api_key}"))
            .map_err(|_| ApiError::Configuration("API key is not a valid HTTP header"))?;
        authorization.set_sensitive(true);
        let mut headers = header::HeaderMap::new();
        headers.insert(header::AUTHORIZATION, authorization);
        headers.insert("originator", header::HeaderValue::from_static("opencode"));
        let http = Client::builder()
            .default_headers(headers)
            .user_agent("opencode/hey-ben")
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(ApiError::Transport)?;
        Ok(Self {
            http,
            responses_url,
        })
    }

    /// Exactly one HTTP request: no retries, streaming, or server-side history.
    pub async fn create_message(
        &self,
        request: &MessagesRequest,
    ) -> Result<MessagesResponse, ApiError> {
        let body = request_body(request)?;
        let response = self
            .http
            .post(self.responses_url.clone())
            .json(&body)
            .send()
            .await
            .map_err(ApiError::Transport)?;
        let status = response.status();
        let request_id = response
            .headers()
            .get("x-request-id")
            .or_else(|| response.headers().get("request-id"))
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let body = response.bytes().await.map_err(ApiError::Transport)?;
        if !status.is_success() {
            let error = serde_json::from_slice::<ErrorEnvelope>(&body).ok();
            let (error_type, message) = match error {
                Some(envelope) => {
                    let detail = envelope.error;
                    // ApiError has one classification slot; retain both when supplied.
                    let kind = match (detail.error_type, detail.code) {
                        (Some(kind), Some(code)) if kind != code => {
                            Some(format!("{kind} ({code})"))
                        }
                        (kind, code) => kind.or(code),
                    };
                    (kind, detail.message)
                }
                None => (None, "server returned a non-API error response".into()),
            };
            return Err(ApiError::Http {
                status,
                request_id,
                error_type,
                message,
            });
        }
        let response: Response =
            serde_json::from_slice(&body).map_err(ApiError::MalformedResponse)?;
        translate_response(response)
    }
}

impl MessagesClient for ResponsesClient {
    async fn create_message(
        &self,
        request: &MessagesRequest,
    ) -> Result<MessagesResponse, ApiError> {
        ResponsesClient::create_message(self, request).await
    }
}

fn request_body(request: &MessagesRequest) -> Result<Value, ApiError> {
    if request.model.trim().is_empty() || request.max_tokens == 0 || request.messages.is_empty() {
        return Err(ApiError::Configuration(
            "Responses requests need a model, positive token limit, and messages",
        ));
    }
    let mut input = Vec::new();
    for message in &request.messages {
        let has_native = message.content.iter().any(|block| {
            matches!(block, ContentBlock::Other(object) if object.get("type").and_then(Value::as_str) == Some(NATIVE_ITEM))
        });
        let mut text = Vec::new();
        let mut native = Vec::new();
        for block in &message.content {
            match block {
                // The native message already contains this display text and metadata.
                ContentBlock::Text(_) if has_native && message.role == Role::Assistant => {}
                ContentBlock::Text(block) if block.extra.is_empty() => {
                    text.push(json!({
                        "type": if message.role == Role::User { "input_text" } else { "output_text" },
                        "text": block.text,
                    }));
                }
                ContentBlock::Other(object)
                    if message.role == Role::Assistant
                        && object.get("type").and_then(Value::as_str) == Some(NATIVE_ITEM) =>
                {
                    if object.len() != 2 {
                        return Err(ApiError::InvalidResponse(
                            "invalid native Responses item wrapper",
                        ));
                    }
                    let item = object.get("item").ok_or(ApiError::InvalidResponse(
                        "native Responses item wrapper has no item",
                    ))?;
                    validate_item(item)?;
                    native.push(item.clone());
                }
                _ => {
                    return Err(ApiError::InvalidResponse(
                        "content block is not supported by text-only Responses chat",
                    ));
                }
            }
        }
        if has_native {
            if native.is_empty() {
                return Err(ApiError::InvalidResponse(
                    "assistant has no native Responses items",
                ));
            }
            input.extend(native);
        } else {
            if text.is_empty() {
                return Err(ApiError::InvalidResponse("message has no text content"));
            }
            input.push(json!({
                "role": if message.role == Role::User { "user" } else { "assistant" },
                "content": text,
            }));
        }
    }
    Ok(json!({
        "model": request.model,
        "max_output_tokens": request.max_tokens,
        "store": false,
        "stream": false,
        "include": ["reasoning.encrypted_content"],
        "input": input,
    }))
}

#[derive(Deserialize)]
struct Response {
    id: String,
    #[serde(rename = "object", alias = "type")]
    response_type: String,
    status: String,
    model: String,
    output: Vec<Value>,
    usage: Usage,
    incomplete_details: Option<IncompleteDetails>,
    error: Option<Value>,
}

#[derive(Deserialize)]
struct IncompleteDetails {
    reason: String,
}

fn translate_response(response: Response) -> Result<MessagesResponse, ApiError> {
    if response.response_type != "response" || response.id.is_empty() || response.model.is_empty() {
        return Err(ApiError::InvalidResponse(
            "expected a Responses API response",
        ));
    }
    if response.error.is_some() {
        return Err(ApiError::InvalidResponse(
            "Responses result contains an error",
        ));
    }
    let stop_reason = match response.status.as_str() {
        "completed" if response.incomplete_details.is_none() => "end_turn",
        "incomplete"
            if response
                .incomplete_details
                .as_ref()
                .map(|details| details.reason.as_str())
                == Some("max_output_tokens") =>
        {
            "max_tokens"
        }
        _ => {
            return Err(ApiError::InvalidResponse(
                "unsupported Responses completion status",
            ));
        }
    };
    let mut content = Vec::new();
    let mut has_text = false;
    for item in response.output {
        for text in validate_item(&item)? {
            has_text |= !text.is_empty();
            content.push(ContentBlock::Text(TextBlock {
                text,
                extra: Map::new(),
            }));
        }
        content.push(ContentBlock::Other(Map::from_iter([
            ("type".into(), Value::String(NATIVE_ITEM.into())),
            ("item".into(), item),
        ])));
    }
    if !has_text {
        return Err(ApiError::InvalidResponse(
            "Responses result has no text output",
        ));
    }
    Ok(MessagesResponse {
        id: response.id,
        message_type: "message".into(),
        role: Role::Assistant,
        content,
        model: response.model,
        stop_reason: Some(stop_reason.into()),
        usage: response.usage,
    })
}

// Validate known fields, while preserving the original JSON (including new
// metadata fields) for replay. Unknown item/content kinds must not disappear.
fn validate_item(item: &Value) -> Result<Vec<String>, ApiError> {
    let kind = item
        .get("type")
        .and_then(Value::as_str)
        .ok_or(ApiError::InvalidResponse(
            "Responses output item must have a string type",
        ))?;
    match kind {
        "message" => {
            let message: OutputMessage =
                serde_json::from_value(item.clone()).map_err(ApiError::MalformedResponse)?;
            if message.id.is_empty() || message.role != "assistant" {
                return Err(ApiError::InvalidResponse(
                    "expected an assistant output message",
                ));
            }
            if message
                .status
                .as_deref()
                .is_some_and(|status| !matches!(status, "completed" | "incomplete"))
            {
                return Err(ApiError::InvalidResponse(
                    "unsupported output message status",
                ));
            }
            if message.content.is_empty() {
                return Err(ApiError::InvalidResponse("output message has no content"));
            }
            let mut text = Vec::new();
            for block in message.content {
                match block.get("type").and_then(Value::as_str) {
                    Some("output_text") => {
                        let block: OutputText =
                            serde_json::from_value(block).map_err(ApiError::MalformedResponse)?;
                        text.push(block.text);
                    }
                    Some("refusal") => {
                        let block: Refusal =
                            serde_json::from_value(block).map_err(ApiError::MalformedResponse)?;
                        text.push(block.refusal);
                    }
                    _ => {
                        return Err(ApiError::InvalidResponse(
                            "unsupported Responses message content",
                        ));
                    }
                }
            }
            Ok(text)
        }
        "reasoning" => {
            let reasoning: Reasoning =
                serde_json::from_value(item.clone()).map_err(ApiError::MalformedResponse)?;
            if reasoning.id.is_empty() {
                return Err(ApiError::InvalidResponse("reasoning item has no ID"));
            }
            for summary in reasoning.summary {
                if summary.kind != "summary_text" {
                    return Err(ApiError::InvalidResponse(
                        "unsupported reasoning summary content",
                    ));
                }
            }
            if let Some(content) = reasoning.content {
                for block in content {
                    if block.kind != "reasoning_text" {
                        return Err(ApiError::InvalidResponse("unsupported reasoning content"));
                    }
                }
            }
            Ok(Vec::new())
        }
        _ => Err(ApiError::InvalidResponse(
            "tool calls and other Responses output items are not supported in text-only chat",
        )),
    }
}

#[derive(Deserialize)]
struct OutputMessage {
    id: String,
    role: String,
    status: Option<String>,
    content: Vec<Value>,
}

#[derive(Deserialize)]
struct OutputText {
    text: String,
    #[serde(default, rename = "annotations")]
    _annotations: Vec<Value>,
    #[serde(rename = "logprobs")]
    _logprobs: Option<Vec<Value>>,
}

#[derive(Deserialize)]
struct Refusal {
    refusal: String,
}

#[derive(Deserialize)]
struct Reasoning {
    id: String,
    summary: Vec<ReasoningText>,
    content: Option<Vec<ReasoningText>>,
    #[serde(rename = "encrypted_content")]
    _encrypted_content: Option<String>,
}

#[derive(Deserialize)]
struct ReasoningText {
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "text")]
    _text: String,
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: ErrorDetail,
}

#[derive(Deserialize)]
struct ErrorDetail {
    #[serde(rename = "type")]
    error_type: Option<String>,
    code: Option<String>,
    message: String,
}
