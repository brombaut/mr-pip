use reqwest::{Client, StatusCode, Url, header};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use serde_json::{Map, Value};
use std::{fmt, time::Duration};

const API_VERSION: &str = "2023-06-01";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<ContentBlock>,
}

impl Message {
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: vec![ContentBlock::Text(TextBlock {
                text: text.into(),
                extra: Map::new(),
            })],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextBlock {
    pub text: String,
    /// Preserve metadata such as citations when replaying the conversation.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolUseBlock {
    pub id: String,
    pub name: String,
    pub input: Map<String, Value>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Known blocks are typed; other block kinds (including thinking signatures)
/// retain their complete JSON rather than being silently dropped on replay.
#[derive(Debug, Clone, PartialEq)]
pub enum ContentBlock {
    Text(TextBlock),
    ToolUse(ToolUseBlock),
    Other(Map<String, Value>),
}

impl<'de> Deserialize<'de> for ContentBlock {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut object = Map::<String, Value>::deserialize(deserializer)?;
        let kind = object
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| de::Error::custom("content block must have a string type"))?;
        match kind {
            "text" => {
                object.remove("type");
                serde_json::from_value(Value::Object(object))
                    .map(Self::Text)
                    .map_err(de::Error::custom)
            }
            "tool_use" => {
                object.remove("type");
                serde_json::from_value(Value::Object(object))
                    .map(Self::ToolUse)
                    .map_err(de::Error::custom)
            }
            _ => Ok(Self::Other(object)),
        }
    }
}

impl Serialize for ContentBlock {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (kind, value) = match self {
            Self::Text(block) => ("text", serde_json::to_value(block)),
            Self::ToolUse(block) => ("tool_use", serde_json::to_value(block)),
            Self::Other(object) => return object.serialize(serializer),
        };
        let mut value = value.map_err(serde::ser::Error::custom)?;
        value
            .as_object_mut()
            .expect("block structs serialize as objects")
            .insert("type".into(), Value::String(kind.into()));
        value.serialize(serializer)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MessagesRequest {
    pub model: String,
    pub max_tokens: u32,
    pub messages: Vec<Message>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessagesResponse {
    pub id: String,
    #[serde(rename = "type")]
    pub message_type: String,
    pub role: Role,
    pub content: Vec<ContentBlock>,
    pub model: String,
    pub stop_reason: Option<String>,
    pub usage: Usage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl MessagesResponse {
    /// Shared envelope invariant, checked by public clients and again before the
    /// agent commits history from an arbitrary MessagesClient implementation.
    pub(crate) fn validate_assistant_message(&self) -> Result<(), ApiError> {
        if self.message_type != "message" || self.role != Role::Assistant {
            return Err(ApiError::InvalidResponse("expected an assistant message"));
        }
        Ok(())
    }

    pub fn into_message(self) -> Message {
        Message {
            role: self.role,
            content: self.content,
        }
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
        let response = self
            .http
            .post(self.url.clone())
            .json(body)
            .send()
            .await
            .map_err(ApiError::Transport)?;
        let status = response.status();
        let request_id = ["x-request-id", "request-id"]
            .iter()
            .find_map(|name| response.headers().get(*name)?.to_str().ok())
            .map(str::to_owned);
        let body = response.bytes().await.map_err(ApiError::Transport)?;
        if status.is_success() {
            return serde_json::from_slice(&body).map_err(ApiError::MalformedResponse);
        }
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
    pub async fn create_message(
        &self,
        request: &MessagesRequest,
    ) -> Result<MessagesResponse, ApiError> {
        let reply: MessagesResponse = self.0.post(request).await?;
        reply.validate_assistant_message()?;
        Ok(reply)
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
            Self::MalformedResponse(error) => write!(f, "malformed model API response: {error}"),
            Self::InvalidResponse(message) => write!(f, "invalid model API response: {message}"),
        }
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
