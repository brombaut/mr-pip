use reqwest::{Client, StatusCode, Url, header};
use serde::{Deserialize, Serialize, de};
use serde_json::{Map, Value, json};
use std::{fmt, time::Duration};

const API_VERSION: &str = "2023-06-01";

/// One OpenAI Responses item: a `message`, `function_call`,
/// `function_call_output`, `reasoning`, ... History is a list of these. Raw
/// JSON, so fields we don't model (signatures, annotations, ids) survive replay.
pub type Item = Value;

/// A user `message` item holding one `input_text` part.
pub fn user_message(text: impl Into<String>) -> Item {
    json!({
        "type": "message",
        "role": "user",
        "content": [{"type": "input_text", "text": text.into()}],
    })
}

/// The visible text of assistant `message` items, in order: `output_text`
/// parts and refusals.
pub fn output_text(items: &[Item]) -> impl Iterator<Item = &str> {
    items
        .iter()
        .filter(|item| item["type"] == "message" && item["role"] == "assistant")
        .filter_map(|item| item["content"].as_array())
        .flatten()
        .filter_map(|part| match part["type"].as_str()? {
            "output_text" => part["text"].as_str(),
            "refusal" => part["refusal"].as_str(),
            _ => None,
        })
}

/// Wire protocol, not provider: any server speaking one of these works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Api {
    Anthropic,
    Responses,
}

/// One inference request, in OpenAI Responses terms. The Responses client
/// sends it almost unchanged; the Anthropic client renames it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Request {
    pub model: String,
    /// The system prompt (#55).
    pub instructions: Option<String>,
    pub max_output_tokens: u32,
    pub input: Vec<Item>,
    /// The protocol to send it over, for a client that speaks both (#149);
    /// `None` is the client's own.
    #[serde(skip)]
    pub api: Option<Api>,
}

/// One reply. `status` is `completed`, or `incomplete` when the output budget
/// ran out; clients reject anything else.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub id: String,
    pub model: String,
    pub status: String,
    pub output: Vec<Item>,
    pub usage: Usage,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// What one request cost in USD (#84): `exact` when the provider reported it,
/// else estimated from `price.<model>` settings. Logged on each `response` line.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Cost {
    pub usd: f64,
    pub exact: bool,
}

impl Response {
    /// Checked by the clients, and again by the agent before it commits history
    /// from an arbitrary `ModelClient`.
    pub(crate) fn validate(&self) -> Result<(), ApiError> {
        if !matches!(self.status.as_str(), "completed" | "incomplete") {
            return Err(ApiError::InvalidResponse("unsupported response status"));
        }
        if self.output.is_empty() {
            return Err(ApiError::InvalidResponse("response has no output"));
        }
        Ok(())
    }
}

/// Joins `path` onto a trusted API root such as `https://api.anthropic.com/v1`.
/// Credentials are sent to that server, so reject URLs that could hide them.
pub(crate) fn endpoint_url(base_url: &str, path: &str) -> Result<Url, ApiError> {
    let mut url = Url::parse(base_url)
        .map_err(|_| ApiError::Configuration("base URL must be an absolute HTTP URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(ApiError::Configuration(
            "base URL must use HTTP(S), without credentials, query, or fragment",
        ));
    }
    url.set_path(&format!("{}/{path}", url.path().trim_end_matches('/')));
    Ok(url)
}

/// One API endpoint and an HTTP client carrying its credential. No Debug
/// implementation: the client holds a sensitive header.
pub(crate) struct Endpoint {
    http: Client,
    url: Url,
}

impl Endpoint {
    /// `auth` is the credential header, sent to `base_url` only, never to a
    /// redirect target.
    pub(crate) fn new(
        base_url: &str,
        path: &str,
        auth: (&'static str, String),
        mut headers: header::HeaderMap,
    ) -> Result<Self, ApiError> {
        let url = endpoint_url(base_url, path)?;
        let mut value = header::HeaderValue::from_str(&auth.1)
            .map_err(|_| ApiError::Configuration("API key is not a valid HTTP header"))?;
        value.set_sensitive(true);
        headers.insert(auth.0, value);
        let http = Client::builder()
            .default_headers(headers)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(ApiError::Transport)?;
        Ok(Self { http, url })
    }

    /// Exactly one POST; the agent decides on retries (#142). A non-success
    /// status becomes `ApiError::Http`; the body is left for the caller (#62).
    pub(crate) async fn send(&self, body: &impl Serialize) -> Result<reqwest::Response, ApiError> {
        let response = self
            .http
            .post(self.url.clone())
            .json(body)
            .send()
            .await
            .map_err(ApiError::Transport)?;
        checked(response).await
    }

    /// The provider's model IDs (#88): one GET to `models` beside this
    /// endpoint, with the same credential. Both protocols answer
    /// `{"data": [{"id": ...}]}`.
    /// ponytail: first page only; Anthropic pages at 20. Follow `has_more` if that bites.
    pub(crate) async fn models(&self) -> Result<Vec<String>, ApiError> {
        #[derive(Deserialize)]
        struct List {
            data: Vec<Listed>,
        }
        #[derive(Deserialize)]
        struct Listed {
            id: String,
        }
        let mut url = self.url.clone();
        url.path_segments_mut()
            .map_err(|_| ApiError::Configuration("base URL cannot have a models path"))?
            .pop()
            .push("models");
        let response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(ApiError::Transport)?;
        let body = checked(response).await?.bytes().await;
        let list: List = serde_json::from_slice(&body.map_err(ApiError::Transport)?)
            .map_err(ApiError::MalformedResponse)?;
        Ok(list.data.into_iter().map(|model| model.id).collect())
    }
}

/// A successful response as it is; any other status becomes `ApiError::Http`.
async fn checked(response: reqwest::Response) -> Result<reqwest::Response, ApiError> {
    let status = response.status();
    let request_id = ["x-request-id", "request-id"]
        .iter()
        .find_map(|name| response.headers().get(*name)?.to_str().ok())
        .map(str::to_owned);
    // ponytail: delay-seconds only; an HTTP-date falls back to backoff (#142).
    let retry_after = response
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok()?.trim().parse().ok())
        .map(Duration::from_secs);
    if status.is_success() {
        return Ok(response);
    }
    let body = response.bytes().await.map_err(ApiError::Transport)?;
    let (error_type, message) = match serde_json::from_slice::<ErrorEnvelope>(&body) {
        Ok(ErrorEnvelope { error }) => {
            // ApiError has one classification slot; retain both when supplied.
            let kind = match (error.error_type, error.code) {
                (Some(kind), Some(code)) if kind != code => Some(format!("{kind} ({code})")),
                (kind, code) => kind.or(code),
            };
            (kind, error.message)
        }
        Err(_) => (None, "server returned a non-API error response".into()),
    };
    Err(ApiError::Http {
        status,
        request_id,
        error_type,
        message,
        retry_after,
    })
}

/// Both protocols' error body: Anthropic sends `type`, OpenAI `type` and/or `code`.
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

pub(crate) fn require_key(api_key: &str) -> Result<(), ApiError> {
    if api_key.trim().is_empty() {
        return Err(ApiError::Configuration("API key must not be empty"));
    }
    Ok(())
}

pub struct AnthropicClient {
    endpoint: Endpoint,
    web_search: bool,
}

impl AnthropicClient {
    /// Any Anthropic Messages-compatible server; `base_url` is its API root.
    pub fn new(api_key: &str, base_url: &str) -> Result<Self, ApiError> {
        require_key(api_key)?;
        let mut headers = header::HeaderMap::new();
        headers.insert(
            "anthropic-version",
            header::HeaderValue::from_static(API_VERSION),
        );
        let endpoint = Endpoint::new(base_url, "messages", ("x-api-key", api_key.into()), headers)?;
        Ok(Self {
            endpoint,
            web_search: false,
        })
    }

    /// Also declare Anthropic's server-side `web_search` tool in tool rounds
    /// (#54, #149). The server runs it; its blocks stay in the reply's content.
    pub fn with_web_search(mut self, on: bool) -> Self {
        self.web_search = on;
        self
    }

    /// The tools to declare: the registry's, and hosted search if on.
    pub(crate) fn tools<'a>(
        &self,
        tools: impl IntoIterator<Item = &'a crate::tools::ToolDefinition>,
    ) -> Vec<Value> {
        let mut tools = anthropic_tools(tools);
        if self.web_search {
            // The basic version: every model that has the tool runs it.
            tools.push(json!({"type": "web_search_20250305", "name": "web_search"}));
        }
        tools
    }

    /// A single request, without automatic retries or conversation mutation.
    /// Text only: a tool call in the reply is refused.
    pub async fn create(&self, request: &Request) -> Result<Response, ApiError> {
        self.send(request, &[]).await
    }

    /// A request declaring `tools` (from [`anthropic_tools`]): the reply may
    /// call them (#149).
    pub async fn create_with_tools(
        &self,
        request: &Request,
        tools: &[Value],
    ) -> Result<Response, ApiError> {
        self.send(request, tools).await
    }

    async fn send(&self, request: &Request, tools: &[Value]) -> Result<Response, ApiError> {
        self.stream(request, tools, &mut |_| {}).await
    }

    /// One streamed request (#149), like the Responses client's: `delta` gets
    /// the first text block as it arrives, and of the rest only how much
    /// (#62, #120). The reply is put together from the events and checked
    /// as a whole when the message stops. A server that answers with plain
    /// JSON works the same, without deltas.
    pub(crate) async fn stream(
        &self,
        request: &Request,
        tools: &[Value],
        delta: &mut dyn FnMut(crate::agent::Delta<'_>),
    ) -> Result<Response, ApiError> {
        use crate::agent::Delta;
        let mut body = anthropic_body(request)?;
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
        body["stream"] = json!(true);
        let mut response = self.endpoint.send(&body).await?;
        let streamed = response
            .headers()
            .get("content-type")
            .is_some_and(|kind| kind.as_bytes().starts_with(b"text/event-stream"));
        if !streamed {
            let body = response.bytes().await.map_err(ApiError::Transport)?;
            let reply: AnthropicReply =
                serde_json::from_slice(&body).map_err(ApiError::MalformedResponse)?;
            return reply.into_response(!tools.is_empty());
        }
        let mut message = Value::Null;
        // Each block as it builds up, and a tool input's JSON so far.
        let (mut blocks, mut inputs): (Vec<Value>, Vec<String>) = (Vec::new(), Vec::new());
        let mut shown = None;
        let mut buffer = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(ApiError::Transport)? {
            buffer.extend_from_slice(&chunk);
            while let Some(end) = buffer.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = buffer.drain(..=end).collect();
                // Each event's JSON names its own type, so `event:` lines add nothing.
                let Some(data) = line.strip_prefix(b"data:") else {
                    continue;
                };
                let Ok(mut event) = serde_json::from_slice::<Value>(data) else {
                    continue;
                };
                let index = event["index"].as_u64().unwrap_or(0) as usize;
                match event["type"].as_str() {
                    Some("message_start") => message = event["message"].take(),
                    Some("content_block_start") => {
                        if blocks.len() <= index {
                            blocks.resize(index + 1, Value::Null);
                            inputs.resize(index + 1, String::new());
                        }
                        blocks[index] = event["content_block"].take();
                    }
                    Some("content_block_delta") => {
                        let Some(block) = blocks.get_mut(index) else {
                            continue;
                        };
                        let change = &event["delta"];
                        let text = |key: &str| change[key].as_str().unwrap_or_default();
                        let append = |block: &mut Value, key: &str, more: &str| {
                            let had = block[key].as_str().unwrap_or_default();
                            block[key] = json!(format!("{had}{more}"));
                        };
                        match change["type"].as_str() {
                            Some("text_delta") => {
                                append(block, "text", text("text"));
                                match *shown.get_or_insert(index) == index {
                                    true => delta(Delta::Text(text("text"))),
                                    false => delta(Delta::Unseen(text("text").chars().count())),
                                }
                            }
                            Some("input_json_delta") => {
                                inputs[index] += text("partial_json");
                                delta(Delta::Unseen(text("partial_json").chars().count()));
                            }
                            Some("thinking_delta") => {
                                append(block, "thinking", text("thinking"));
                                delta(Delta::Unseen(text("thinking").chars().count()));
                            }
                            Some("signature_delta") => {
                                append(block, "signature", text("signature"))
                            }
                            Some("citations_delta") => {
                                if !block["citations"].is_array() {
                                    block["citations"] = json!([]);
                                }
                                if let Some(list) = block["citations"].as_array_mut() {
                                    list.push(change["citation"].clone());
                                }
                            }
                            _ => {}
                        }
                    }
                    Some("content_block_stop") => {
                        if let Some(json) = inputs.get(index).filter(|json| !json.is_empty()) {
                            blocks[index]["input"] = serde_json::from_str(json).map_err(|_| {
                                ApiError::InvalidResponse("tool input did not stream as JSON")
                            })?;
                        }
                    }
                    Some("message_delta") => {
                        if let Some(stop) = event["delta"]["stop_reason"].as_str() {
                            message["stop_reason"] = json!(stop);
                        }
                        if let Some(usage) = event["usage"].as_object() {
                            for (key, value) in usage {
                                message["usage"][key] = value.clone();
                            }
                        }
                    }
                    Some("message_stop") => {
                        message["content"] = json!(blocks);
                        let reply: AnthropicReply =
                            serde_json::from_value(message).map_err(ApiError::MalformedResponse)?;
                        return reply.into_response(!tools.is_empty());
                    }
                    Some("error") => {
                        let error = &event["error"];
                        let kind = error["type"].as_str().unwrap_or("error");
                        // Overloaded (529) and API errors mid-stream count as
                        // server errors, so an unanswered request is retried (#142).
                        let status = match kind {
                            "overloaded_error" => 529,
                            "rate_limit_error" => 429,
                            "invalid_request_error" => 400,
                            _ => 500,
                        };
                        return Err(ApiError::Http {
                            status: StatusCode::from_u16(status).expect("a valid status"),
                            request_id: None,
                            error_type: Some(kind.to_owned()),
                            message: error["message"]
                                .as_str()
                                .unwrap_or("Anthropic stream reported an error")
                                .to_owned(),
                            retry_after: None,
                        });
                    }
                    _ => {}
                }
            }
        }
        Err(ApiError::InvalidResponse(
            "Anthropic stream ended before the message stopped",
        ))
    }

    pub async fn models(&self) -> Result<Vec<String>, ApiError> {
        self.endpoint.models().await
    }
}

/// Anthropic tool declarations: name, description and JSON Schema (#149).
pub fn anthropic_tools<'a>(
    tools: impl IntoIterator<Item = &'a crate::tools::ToolDefinition>,
) -> Vec<Value> {
    tools
        .into_iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.input_schema,
            })
        })
        .collect()
}

/// `instructions` → `system`, items → `messages`, `input_text`/`output_text`
/// parts → `text`. Other parts (thinking, citations) pass through untouched.
/// A `function_call` becomes a `tool_use` block and its output a
/// `tool_result` (#149); blocks for the same role in a row share a message,
/// as Anthropic wants turns to alternate. Responses `reasoning` and hosted
/// tool items have no Anthropic form and are left out.
fn anthropic_body(request: &Request) -> Result<Value, ApiError> {
    let mut messages: Vec<(&str, Vec<Value>)> = Vec::new();
    for item in &request.input {
        let (role, blocks) = match item["type"].as_str() {
            Some("message") => {
                let (Some(role @ ("user" | "assistant")), Some(content)) =
                    (item["role"].as_str(), item["content"].as_array())
                else {
                    return Err(ApiError::InvalidResponse(
                        "Anthropic history holds only user and assistant messages",
                    ));
                };
                let content = content.iter().map(|part| {
                    let mut part = part.clone();
                    if matches!(part["type"].as_str(), Some("input_text" | "output_text")) {
                        part["type"] = json!("text");
                    }
                    part
                });
                (role, content.collect())
            }
            Some("function_call") => {
                // Arguments that aren't a JSON object were refused locally;
                // the call still needs an object here.
                let input = item["arguments"]
                    .as_str()
                    .and_then(|text| serde_json::from_str::<Value>(text).ok())
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                let block = json!({"type": "tool_use", "id": item["call_id"],
                    "name": item["name"], "input": input});
                ("assistant", vec![block])
            }
            Some("function_call_output") => {
                let block = json!({"type": "tool_result", "tool_use_id": item["call_id"],
                    "content": item["output"]});
                ("user", vec![block])
            }
            _ => continue,
        };
        match messages.last_mut() {
            Some((last, content)) if *last == role => content.extend(blocks),
            _ => messages.push((role, blocks)),
        }
    }
    let messages: Vec<Value> = messages
        .into_iter()
        .map(|(role, content)| json!({"role": role, "content": content}))
        .collect();
    let mut body = json!({
        "model": request.model,
        "max_tokens": request.max_output_tokens,
        "messages": messages,
    });
    if let Some(system) = &request.instructions {
        body["system"] = json!(system);
    }
    Ok(body)
}

#[derive(Deserialize)]
struct AnthropicReply {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    role: String,
    model: String,
    content: Vec<Map<String, Value>>,
    stop_reason: Option<String>,
    usage: Usage,
}

impl AnthropicReply {
    /// One assistant `message` item; `text` blocks become `output_text`. With
    /// `tools`, each `tool_use` block becomes a `function_call` item after it
    /// (#149); without, a tool call is refused.
    fn into_response(self, tools: bool) -> Result<Response, ApiError> {
        if self.kind != "message" || self.role != "assistant" {
            return Err(ApiError::InvalidResponse("expected an assistant message"));
        }
        let malformed = |message| ApiError::MalformedResponse(de::Error::custom(message));
        let unsupported = || ApiError::InvalidResponse("Anthropic tool use needs tools");
        let (mut content, mut calls) = (Vec::new(), Vec::new());
        for mut block in self.content {
            match block.get("type").and_then(Value::as_str) {
                Some("text") if block.get("text").is_some_and(Value::is_string) => {
                    block.insert("type".into(), json!("output_text"));
                }
                Some("text") => return Err(malformed("text block needs a string text")),
                Some("tool_use") if tools => {
                    let (Some(id), Some(name)) = (
                        block.get("id").and_then(Value::as_str),
                        block.get("name").and_then(Value::as_str),
                    ) else {
                        return Err(malformed("tool_use block needs a string id and name"));
                    };
                    let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
                    calls.push(json!({"type": "function_call", "id": format!("fc_{id}"),
                        "call_id": id, "name": name, "arguments": input.to_string()}));
                    continue;
                }
                Some("tool_use") => return Err(unsupported()),
                Some(_) => {}
                None => return Err(malformed("content block must have a string type")),
            }
            content.push(Value::Object(block));
        }
        let status = match self.stop_reason.as_deref() {
            Some("tool_use") if !tools => return Err(unsupported()),
            Some("max_tokens") => "incomplete",
            _ => "completed",
        };
        let mut output = Vec::new();
        if !content.is_empty() {
            output.push(json!({"type": "message", "role": "assistant", "content": content}));
        }
        output.extend(calls);
        if output.is_empty() {
            return Err(ApiError::InvalidResponse(
                "assistant response has no content",
            ));
        }
        Ok(Response {
            id: self.id,
            model: self.model,
            status: status.into(),
            output,
            usage: self.usage,
        })
    }
}

#[derive(Debug)]
pub enum ApiError {
    Cancelled,
    InvalidInput(&'static str),
    Configuration(&'static str),
    Transport(reqwest::Error),
    Http {
        status: StatusCode,
        request_id: Option<String>,
        error_type: Option<String>,
        message: String,
        /// The server's `Retry-After`, when it sent one (#142).
        retry_after: Option<Duration>,
    },
    MalformedResponse(serde_json::Error),
    InvalidResponse(&'static str),
    /// A crew member used up its requests (#76).
    OutOfTurns,
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => write!(
                f,
                "turn interrupted; complete tool rounds retained; cancellation does not undo side effects or guarantee provider billing stopped"
            ),
            Self::InvalidInput(message) => write!(f, "invalid input: {message}"),
            Self::Configuration(message) => write!(f, "invalid API configuration: {message}"),
            Self::Transport(error) => write!(f, "model API request failed: {error}"),
            Self::Http {
                status,
                request_id,
                error_type,
                message,
                ..
            } => {
                write!(f, "model API HTTP {status}")?;
                if let Some(kind) = error_type {
                    write!(f, " ({kind})")?;
                }
                if let Some(id) = request_id {
                    write!(f, " [request {id}]")?;
                }
                write!(f, ": {message}")
            }
            Self::OutOfTurns => write!(f, "ran out of turns"),
            Self::MalformedResponse(error) => write!(f, "malformed model API response: {error}"),
            Self::InvalidResponse(message) => write!(f, "invalid model API response: {message}"),
        }
    }
}

/// The most retries of one request, and the longest wait honoured (#142).
pub const RETRIES: u32 = 4;
const LONGEST_WAIT: Duration = Duration::from_secs(60);

impl ApiError {
    /// How long to wait before retry `attempt` (1-based), or None when this
    /// failure must not be retried (#142). Only a request never answered is
    /// retried: 429, 5xx, and a connection that failed or timed out. A 400,
    /// a bad reply or a refusal is final. Waits 1s, 2s, 4s, 8s unless the
    /// server said how long, capped at a minute.
    pub fn retry_wait(&self, attempt: u32) -> Option<Duration> {
        // ponytail: clock-nanos jitter, up to a quarter second; no RNG crate.
        let jitter = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |now| now.subsec_nanos() % 250_000_000);
        let backoff = Duration::from_secs(1 << attempt.saturating_sub(1).min(5))
            + Duration::from_nanos(jitter.into());
        match self {
            Self::Http {
                status,
                retry_after,
                ..
            } if *status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() => {
                Some(retry_after.unwrap_or(backoff).min(LONGEST_WAIT))
            }
            Self::Transport(error) if !error.is_builder() => Some(backoff),
            _ => None,
        }
    }

    /// The provider refused the request as too long for the model (#112).
    /// ponytail: matched on the wording OpenAI, Anthropic and their clones
    /// use; add a phrase when a provider words it differently.
    pub fn is_context_overflow(&self) -> bool {
        let Self::Http {
            status,
            error_type,
            message,
            ..
        } = self
        else {
            return false;
        };
        let text = format!("{} {message}", error_type.as_deref().unwrap_or("")).to_lowercase();
        matches!(status.as_u16(), 400 | 413)
            && [
                "context_length",
                "context length",
                "context window",
                "too long",
                "too large",
                "too_large",
                "too many tokens",
            ]
            .iter()
            .any(|phrase| text.contains(phrase))
    }
}

impl std::error::Error for ApiError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(error) => Some(error),
            Self::MalformedResponse(error) => Some(error),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #112: OpenAI's and Anthropic's wording for a too-long request.
    #[test]
    fn context_overflow_is_recognized_by_its_wording() {
        let http = |status: u16, kind: Option<&str>, message: &str| ApiError::Http {
            status: StatusCode::from_u16(status).unwrap(),
            request_id: None,
            error_type: kind.map(str::to_owned),
            message: message.into(),
            retry_after: None,
        };
        let openai = http(
            400,
            Some("invalid_request_error (context_length_exceeded)"),
            "x",
        );
        let anthropic = http(
            400,
            Some("invalid_request_error"),
            "prompt is too long: 210000 tokens > 200000 maximum",
        );
        let large = http(
            413,
            Some("request_too_large"),
            "Request exceeds the maximum size",
        );
        assert!(openai.is_context_overflow());
        assert!(anthropic.is_context_overflow());
        assert!(large.is_context_overflow());
        assert!(!http(400, None, "invalid model").is_context_overflow());
        assert!(!http(429, None, "too many tokens per minute").is_context_overflow());
        assert!(!ApiError::OutOfTurns.is_context_overflow());
    }

    /// #142: 429 and 5xx back off (or wait as told, at most a minute); 400 never retries.
    #[test]
    fn only_rate_limits_and_server_errors_are_retried() {
        let http = |status: u16, retry_after: Option<u64>| ApiError::Http {
            status: StatusCode::from_u16(status).unwrap(),
            request_id: None,
            error_type: None,
            message: "x".into(),
            retry_after: retry_after.map(Duration::from_secs),
        };
        let secs = |error: &ApiError, attempt| error.retry_wait(attempt).map(|d| d.as_secs());
        assert_eq!(secs(&http(429, None), 1), Some(1));
        assert_eq!(secs(&http(503, None), 4), Some(8));
        assert_eq!(secs(&http(429, Some(7)), 1), Some(7));
        assert_eq!(secs(&http(429, Some(3600)), 1), Some(60));
        assert_eq!(secs(&http(400, None), 1), None);
        assert_eq!(secs(&http(404, None), 1), None);
        assert_eq!(secs(&ApiError::Cancelled, 1), None);
        assert_eq!(secs(&ApiError::InvalidResponse("x"), 1), None);
    }
}
