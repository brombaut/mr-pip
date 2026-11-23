use reqwest::{Client, StatusCode, Url, header};
use serde::de::DeserializeOwned;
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

/// One inference request, in OpenAI Responses terms. The Responses client
/// sends it almost unchanged; the Anthropic client renames it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Request {
    pub model: String,
    /// The system prompt (#55).
    pub instructions: Option<String>,
    pub max_output_tokens: u32,
    pub input: Vec<Item>,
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

    /// Exactly one POST: no retries. A non-success status becomes `ApiError::Http`.
    pub(crate) async fn post<T: DeserializeOwned>(
        &self,
        body: &impl Serialize,
    ) -> Result<T, ApiError> {
        let body = self.send(body).await?.bytes().await;
        serde_json::from_slice(&body.map_err(ApiError::Transport)?)
            .map_err(ApiError::MalformedResponse)
    }

    /// `post`, with the successful body left unread for the caller (#62).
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

pub struct AnthropicClient(Endpoint);

impl AnthropicClient {
    /// Any Anthropic Messages-compatible server; `base_url` is its API root.
    pub fn new(api_key: &str, base_url: &str) -> Result<Self, ApiError> {
        require_key(api_key)?;
        let mut headers = header::HeaderMap::new();
        headers.insert(
            "anthropic-version",
            header::HeaderValue::from_static(API_VERSION),
        );
        Endpoint::new(base_url, "messages", ("x-api-key", api_key.into()), headers).map(Self)
    }

    /// A single request, without automatic retries or conversation mutation.
    /// Text only: history must be `message` items, and a tool call is refused.
    pub async fn create(&self, request: &Request) -> Result<Response, ApiError> {
        let reply: AnthropicReply = self.0.post(&anthropic_body(request)?).await?;
        reply.into_response()
    }

    pub async fn models(&self) -> Result<Vec<String>, ApiError> {
        self.0.models().await
    }
}

/// `instructions` → `system`, items → `messages`, `input_text`/`output_text`
/// parts → `text`. Other parts (thinking, citations) pass through untouched.
fn anthropic_body(request: &Request) -> Result<Value, ApiError> {
    let mut messages = Vec::new();
    for item in &request.input {
        let (Some("message"), Some(role @ ("user" | "assistant")), Some(content)) = (
            item["type"].as_str(),
            item["role"].as_str(),
            item["content"].as_array(),
        ) else {
            return Err(ApiError::InvalidResponse(
                "Anthropic history holds only user and assistant messages",
            ));
        };
        let content: Vec<Value> = content
            .iter()
            .map(|part| {
                let mut part = part.clone();
                if matches!(part["type"].as_str(), Some("input_text" | "output_text")) {
                    part["type"] = json!("text");
                }
                part
            })
            .collect();
        messages.push(json!({"role": role, "content": content}));
    }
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
    /// One assistant `message` item; `text` blocks become `output_text`.
    fn into_response(self) -> Result<Response, ApiError> {
        if self.kind != "message" || self.role != "assistant" {
            return Err(ApiError::InvalidResponse("expected an assistant message"));
        }
        let malformed = |message| ApiError::MalformedResponse(de::Error::custom(message));
        let mut content = Vec::new();
        for mut block in self.content {
            match block.get("type").and_then(Value::as_str) {
                Some("text") if block.get("text").is_some_and(Value::is_string) => {
                    block.insert("type".into(), json!("output_text"));
                }
                Some("text") => return Err(malformed("text block needs a string text")),
                Some("tool_use") => {
                    return Err(ApiError::InvalidResponse(
                        "Anthropic tool use is not supported",
                    ));
                }
                Some(_) => {}
                None => return Err(malformed("content block must have a string type")),
            }
            content.push(Value::Object(block));
        }
        let status = match self.stop_reason.as_deref() {
            Some("tool_use") => {
                return Err(ApiError::InvalidResponse(
                    "Anthropic tool use is not supported",
                ));
            }
            Some("max_tokens") => "incomplete",
            _ => "completed",
        };
        if content.is_empty() {
            return Err(ApiError::InvalidResponse(
                "assistant response has no content",
            ));
        }
        Ok(Response {
            id: self.id,
            model: self.model,
            status: status.into(),
            output: vec![json!({"type": "message", "role": "assistant", "content": content})],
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

impl ApiError {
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
}
