use crate::api::{
    AnthropicClient, ApiError, ContentBlock, Message, MessagesRequest, MessagesResponse,
};
use crate::{
    responses::{self, ResponsesClient},
    tools::{Cancellation, ToolContext, ToolDefinition, ToolEvent, ToolRegistry},
};
use std::{collections::HashSet, future::Future};

/// Small test seam around inference, not a generalized provider abstraction.
pub trait MessagesClient {
    fn create_message(
        &self,
        request: &MessagesRequest,
    ) -> impl Future<Output = Result<MessagesResponse, ApiError>>;

    /// Responses-only loop seam. Text clients fail closed, never advertise tools.
    fn create_tool_message(
        &self,
        _request: &MessagesRequest,
        _registry: &ToolRegistry,
    ) -> impl Future<Output = Result<MessagesResponse, ApiError>> {
        async {
            Err(ApiError::Configuration(
                "this client does not support tool rounds",
            ))
        }
    }
}

impl MessagesClient for AnthropicClient {
    async fn create_message(
        &self,
        request: &MessagesRequest,
    ) -> Result<MessagesResponse, ApiError> {
        AnthropicClient::create_message(self, request).await
    }
}

/// Intermediate text is emitted before dispatch; final text stays in the reply.
/// Observers run synchronously and must not panic or expose raw tool data.
pub enum AgentEvent<'a> {
    AssistantText(&'a str),
    /// About to send an inference request carrying this many history messages.
    Request(usize),
    /// A received reply, before validation.
    Response(&'a MessagesResponse),
    Tool(ToolEvent<'a>),
}

pub struct Agent<C> {
    client: C,
    request: MessagesRequest,
    tools: Option<(ToolRegistry, ToolContext)>,
}

impl Agent<ResponsesClient> {
    /// Explicit opt-in with real handlers. Empty registries are rejected, not
    /// advertised. No built-ins or terminal approval policy are supplied here.
    /// Each turn supplies a fresh cancellation token; the context token is replaced.
    pub fn with_tools(
        client: ResponsesClient,
        model: impl Into<String>,
        max_tokens: u32,
        registry: ToolRegistry,
        context: ToolContext,
    ) -> Result<Self, ApiError> {
        if registry.definitions().next().is_none() {
            return Err(ApiError::Configuration(
                "tool loop needs a nonempty registry",
            ));
        }
        let mut agent = Self::new(client, model, max_tokens);
        agent.tools = Some((registry, context));
        Ok(agent)
    }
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
            tools: None,
        }
    }

    pub fn history(&self) -> &[Message] {
        &self.request.messages
    }

    /// Drop everything after the first `len` messages: back to an earlier
    /// complete state, e.g. before a turn cancelled with Esc (#40).
    pub fn truncate_history(&mut self, len: usize) {
        self.request.messages.truncate(len);
    }

    /// Continue a saved session (#41). History is native to one wire protocol.
    pub fn set_history(&mut self, messages: Vec<Message>) {
        self.request.messages = messages;
    }

    /// Empty when tools are off.
    pub fn tool_definitions(&self) -> impl Iterator<Item = &ToolDefinition> {
        self.tools
            .iter()
            .flat_map(|(registry, _)| registry.definitions())
    }

    pub fn model(&self) -> &str {
        &self.request.model
    }

    /// Used from the next request on (#44).
    pub fn set_model(&mut self, model: impl Into<String>) {
        self.request.model = model.into();
    }

    /// One inference request; only it is dropped on cancellation.
    async fn infer(
        &self,
        pending: &MessagesRequest,
        cancellation: &Cancellation,
    ) -> Result<MessagesResponse, ApiError> {
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => Err(ApiError::Cancelled),
            reply = async {
                match &self.tools {
                    Some((registry, _)) => self.client.create_tool_message(pending, registry).await,
                    None => self.client.create_message(pending).await,
                }
            } => reply,
        }
    }

    /// Replace history with the model's summary of it (#46): one request with
    /// `prompt` appended, then history becomes `note` and the reply. History is
    /// untouched unless a complete text-only reply comes back. Tools stay
    /// declared so native history with calls is valid, but a call is refused.
    pub async fn compact(
        &mut self,
        prompt: &str,
        note: &str,
        cancellation: Cancellation,
        events: &mut impl FnMut(AgentEvent<'_>),
    ) -> Result<MessagesResponse, ApiError> {
        if self.request.messages.is_empty() {
            return Err(ApiError::InvalidInput("nothing to compact yet"));
        }
        let mut pending = self.request.clone();
        pending.messages.push(Message::user(prompt));
        events(AgentEvent::Request(pending.messages.len()));
        let reply = self.infer(&pending, &cancellation).await?;
        events(AgentEvent::Response(&reply));
        reply.validate_assistant_message()?;
        let text = reply
            .content
            .iter()
            .any(|block| matches!(block, ContentBlock::Text(text) if !text.text.trim().is_empty()));
        if !text
            || reply
                .content
                .iter()
                .any(|block| matches!(block, ContentBlock::ToolUse(_)))
            || !responses::tool_calls(&reply.content)?.is_empty()
        {
            return Err(ApiError::InvalidResponse(
                "the summary must be text only; history is unchanged",
            ));
        }
        if reply.stop_reason.as_deref() != Some("end_turn") {
            return Err(ApiError::InvalidResponse(
                "the summary was cut off (raise max_tokens); history is unchanged",
            ));
        }
        self.request.messages = vec![Message::user(note), reply.clone().into_message()];
        Ok(reply)
    }

    pub async fn send_message(
        &mut self,
        text: impl Into<String>,
    ) -> Result<MessagesResponse, ApiError> {
        self.send_message_with_cancellation(text, Cancellation::default())
            .await
    }

    /// Stage inference; commit only valid text or complete call/output rounds.
    /// Cancel using the token and AWAIT this future: dropping active handlers
    /// cannot finalize side effects/history. No automatic retry or tool replay.
    pub async fn send_message_with_cancellation(
        &mut self,
        text: impl Into<String>,
        cancellation: Cancellation,
    ) -> Result<MessagesResponse, ApiError> {
        self.send_message_with_events(text, cancellation, &mut |_| {})
            .await
    }

    /// Like cancellation-aware send, with synchronous intermediate observations.
    /// Observer failure must signal cancellation, then still await finalization.
    pub async fn send_message_with_events(
        &mut self,
        text: impl Into<String>,
        cancellation: Cancellation,
        events: &mut impl FnMut(AgentEvent<'_>),
    ) -> Result<MessagesResponse, ApiError> {
        let text = text.into();
        if text.trim().is_empty() {
            return Err(ApiError::InvalidInput("message must not be blank"));
        }
        if self.request.model.trim().is_empty() || self.request.max_tokens == 0 {
            return Err(ApiError::Configuration(
                "turn needs a model and positive token limit",
            ));
        }
        let mut pending = self.request.clone();
        pending.messages.push(Message::user(text));
        let mut seen = HashSet::new();
        for message in &self.request.messages {
            seen.extend(
                responses::tool_calls(&message.content)?
                    .into_iter()
                    .map(|c| c.call_id),
            );
        }
        loop {
            events(AgentEvent::Request(pending.messages.len()));
            // Only inference is dropped on cancellation, never dispatch/cleanup.
            let reply = self.infer(&pending, &cancellation).await?;
            events(AgentEvent::Response(&reply));
            reply.validate_assistant_message()?;
            if reply.stop_reason.as_deref() == Some("tool_use")
                || reply
                    .content
                    .iter()
                    .any(|block| matches!(block, ContentBlock::ToolUse(_)))
            {
                return Err(ApiError::InvalidResponse(
                    "Anthropic tool use is not supported",
                ));
            }
            if reply.content.is_empty() {
                return Err(ApiError::InvalidResponse(
                    "assistant response has no content",
                ));
            }
            let calls = responses::tool_calls(&reply.content)?;
            if calls.is_empty() {
                pending.messages.push(reply.clone().into_message());
                self.request = pending;
                return Ok(reply);
            }
            let Some((registry, template)) = &self.tools else {
                return Err(ApiError::InvalidResponse(
                    "tool use is not supported in text-only chat",
                ));
            };
            for call in &calls {
                if !seen.insert(call.call_id.clone()) {
                    return Err(ApiError::InvalidResponse(
                        "reused function call ID; not executed",
                    ));
                }
            }
            let mut context = template.clone();
            context.cancellation = cancellation.clone();
            for block in &reply.content {
                if let ContentBlock::Text(block) = block {
                    events(AgentEvent::AssistantText(&block.text));
                }
            }
            let results = registry
                .dispatch_all_with_events(&calls, &context, &mut |event| {
                    events(AgentEvent::Tool(event));
                })
                .await;
            // No await between finalization and the complete-round commit.
            pending.messages.push(reply.into_message());
            pending.messages.push(responses::tool_outputs(results));
            self.request = pending.clone();
            if cancellation.is_cancelled() {
                return Err(ApiError::Cancelled);
            }
        }
    }
}

#[cfg(test)]
mod cancellation_tests {
    use super::*;
    use schemars::JsonSchema;
    use serde::Deserialize;
    use serde_json::{Value, json};
    use std::{
        cell::Cell,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    struct CancelOnReply {
        cancellation: Cancellation,
        calls: Cell<usize>,
    }
    impl MessagesClient for CancelOnReply {
        async fn create_message(&self, _: &MessagesRequest) -> Result<MessagesResponse, ApiError> {
            unreachable!("tool-enabled test uses the registry seam")
        }
        async fn create_tool_message(
            &self,
            _: &MessagesRequest,
            _: &ToolRegistry,
        ) -> Result<MessagesResponse, ApiError> {
            self.calls.set(self.calls.get() + 1);
            // Cancellation races acceptance of a VALID reply, after select's
            // cancellation branch was polled. Dispatch must finalize even here.
            self.cancellation.cancel();
            Ok(serde_json::from_value(json!({"id":"r", "type":"message", "role":"assistant",
                "model":"m", "stop_reason":"end_turn", "usage":{"input_tokens":1,"output_tokens":1},
                "content":[{"type":"__mr_pip_responses_item", "item":{
                    "type":"function_call", "id":"fc", "call_id":"a", "name":"fake", "arguments":"{}"}}]})).unwrap())
        }
    }

    #[derive(Deserialize, JsonSchema)]
    struct Empty {}

    #[tokio::test]
    async fn cancellation_after_valid_reply_before_dispatch_commits_not_executed_results() {
        let cancellation = Cancellation::default();
        let mut agent = Agent::new(
            CancelOnReply {
                cancellation: cancellation.clone(),
                calls: Cell::new(0),
            },
            "m",
            256,
        );
        let starts = Arc::new(AtomicUsize::new(0));
        let observed = starts.clone();
        let mut registry = ToolRegistry::default();
        registry
            .register("fake", "fake tool", move |_: Empty, _| {
                observed.fetch_add(1, Ordering::SeqCst);
                async {
                    crate::tools::ToolOutcome::Success {
                        output: Value::Null,
                    }
                }
            })
            .unwrap();
        agent.tools = Some((
            registry,
            ToolContext {
                workspace: "/unused".into(),
                confirmation: None,
                cancellation: Cancellation::default(),
            },
        ));
        assert!(matches!(
            agent
                .send_message_with_cancellation("go", cancellation)
                .await,
            Err(ApiError::Cancelled)
        ));
        assert_eq!(agent.client.calls.get(), 1);
        assert_eq!(starts.load(Ordering::SeqCst), 0);
        assert_eq!(agent.history().len(), 3);
        let ContentBlock::Other(output) = &agent.history()[2].content[0] else {
            panic!("native output expected")
        };
        let result: Value =
            serde_json::from_str(output["item"]["output"].as_str().unwrap()).unwrap();
        assert_eq!(
            result,
            json!({"status":"interrupted", "output":null, "reason":"cancelled; not executed", "side_effects_uncertain":false})
        );
    }
}
