use reqwest::{Client, StatusCode, Url, header};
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

/// No Debug implementation: the HTTP client holds a sensitive credential.
pub struct AnthropicClient {
    http: Client,
    messages_url: Url,
}

impl AnthropicClient {
    /// Any Anthropic Messages-compatible server; `base_url` is its API root.
    /// Credentials are sent to that server, but never to a redirect target.
    pub fn new(api_key: &str, base_url: &str) -> Result<Self, ApiError> {
        if api_key.trim().is_empty() {
            return Err(ApiError::Configuration("API key must not be empty"));
        }
        let messages_url = endpoint_url(base_url, "messages")?;
        let mut key = header::HeaderValue::from_str(api_key)
            .map_err(|_| ApiError::Configuration("API key is not a valid HTTP header"))?;
        key.set_sensitive(true);
        let mut headers = header::HeaderMap::new();
        headers.insert("x-api-key", key);
        headers.insert(
            "anthropic-version",
            header::HeaderValue::from_static(API_VERSION),
        );
        let http = Client::builder()
            .default_headers(headers)
            // Never forward credentials to a redirect target.
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(ApiError::Transport)?;
        Ok(Self { http, messages_url })
    }

    /// A single request, without automatic retries or conversation mutation.
    pub async fn create_message(
        &self,
        request: &MessagesRequest,
    ) -> Result<MessagesResponse, ApiError> {
        let response = self
            .http
            .post(self.messages_url.clone())
            .json(request)
            .send()
            .await
            .map_err(ApiError::Transport)?;
        let status = response.status();
        let request_id = response
            .headers()
            .get("request-id")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let body = response.bytes().await.map_err(ApiError::Transport)?;
        if !status.is_success() {
            let envelope = serde_json::from_slice::<ErrorEnvelope>(&body).ok();
            return Err(ApiError::Http {
                status,
                request_id,
                error_type: envelope.as_ref().map(|e| e.error.error_type.clone()),
                message: envelope
                    .map(|e| e.error.message)
                    .unwrap_or_else(|| "server returned a non-API error response".into()),
            });
        }
        let reply: MessagesResponse =
            serde_json::from_slice(&body).map_err(ApiError::MalformedResponse)?;
        reply.validate_assistant_message()?;
        Ok(reply)
    }
}

#[derive(Debug, Deserialize)]
struct ErrorEnvelope {
    error: ErrorDetail,
}

#[derive(Debug, Deserialize)]
struct ErrorDetail {
    #[serde(rename = "type")]
    error_type: String,
    message: String,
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
