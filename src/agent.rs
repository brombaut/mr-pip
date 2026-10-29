use crate::api::{
    AnthropicClient, ApiError, ContentBlock, Message, MessagesRequest, MessagesResponse, Role,
};
use std::future::Future;

/// Small test seam around inference, not a generalized provider abstraction.
pub trait MessagesClient {
    fn create_message(
        &self,
        request: &MessagesRequest,
    ) -> impl Future<Output = Result<MessagesResponse, ApiError>>;
}

impl MessagesClient for AnthropicClient {
    async fn create_message(
        &self,
        request: &MessagesRequest,
    ) -> Result<MessagesResponse, ApiError> {
        AnthropicClient::create_message(self, request).await
    }
}

pub struct Agent<C> {
    client: C,
    request: MessagesRequest,
}

impl<C: MessagesClient> Agent<C> {
    pub fn new(client: C, model: impl Into<String>, max_tokens: u32) -> Self {
        Self {
            client,
            request: MessagesRequest {
                model: model.into(),
                max_tokens,
                messages: Vec::new(),
            },
        }
    }

    pub fn history(&self) -> &[Message] {
        &self.request.messages
    }

    /// Commit the user/assistant pair only after a valid response arrives.
    /// Failure or dropping this future leaves history unchanged; retrying is an
    /// explicit new user action, never an automatic duplicate API request.
    pub async fn send_message(
        &mut self,
        text: impl Into<String>,
    ) -> Result<MessagesResponse, ApiError> {
        let text = text.into();
        if text.trim().is_empty() {
            return Err(ApiError::Configuration("message must not be blank"));
        }
        let mut pending = self.request.clone();
        pending.messages.push(Message::user(text));
        let reply = self.client.create_message(&pending).await?;
        if reply.role != Role::Assistant || reply.message_type != "message" {
            return Err(ApiError::InvalidResponse("expected an assistant message"));
        }
        // No tools are advertised yet. Never persist an unanswered tool call:
        // it would leave the following request with an invalid tool protocol.
        if reply.stop_reason.as_deref() == Some("tool_use")
            || reply
                .content
                .iter()
                .any(|block| matches!(block, ContentBlock::ToolUse(_)))
        {
            return Err(ApiError::InvalidResponse(
                "tool use is not supported in text-only chat",
            ));
        }
        if reply.content.is_empty() {
            return Err(ApiError::InvalidResponse(
                "assistant response has no content",
            ));
        }
        pending.messages.push(reply.clone().into_message());
        self.request = pending;
        Ok(reply)
    }
}
