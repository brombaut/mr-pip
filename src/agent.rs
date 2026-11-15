use crate::api::{AnthropicClient, ApiError, Item, Request, Response, output_text, user_message};
use crate::{
    responses::{self, ResponsesClient},
    tools::{
        Cancellation, ToolCall, ToolContext, ToolDefinition, ToolEvent, ToolOutcome, ToolRegistry,
    },
};
use serde_json::{Value, json};
use std::{collections::HashSet, future::Future};

/// Small test seam around inference, not a generalized provider abstraction.
pub trait ModelClient {
    fn create(&self, request: &Request) -> impl Future<Output = Result<Response, ApiError>>;

    /// Responses-only loop seam. Text clients fail closed, never advertise tools.
    fn create_with_tools(
        &self,
        _request: &Request,
        _registry: &ToolRegistry,
    ) -> impl Future<Output = Result<Response, ApiError>> {
        async {
            Err(ApiError::Configuration(
                "this client does not support tool rounds",
            ))
        }
    }

    /// What the agent calls: `create`, or `create_with_tools` given a
    /// registry, with the reply's text passed to `text` as it arrives (#62).
    /// Clients that cannot stream report nothing; the reply is the same.
    fn stream(
        &self,
        request: &Request,
        registry: Option<&ToolRegistry>,
        _text: &mut dyn FnMut(&str),
    ) -> impl Future<Output = Result<Response, ApiError>> {
        async move {
            match registry {
                Some(registry) => self.create_with_tools(request, registry).await,
                None => self.create(request).await,
            }
        }
    }
}

impl ModelClient for AnthropicClient {
    async fn create(&self, request: &Request) -> Result<Response, ApiError> {
        AnthropicClient::create(self, request).await
    }
}

/// Intermediate text is emitted before dispatch; final text stays in the reply.
/// Observers run synchronously and must not panic or expose raw tool data.
pub enum AgentEvent<'a> {
    AssistantText(&'a str),
    /// Reply text as it arrives (#62): display only, never logged or kept.
    /// The complete text still follows in `AssistantText` or the reply.
    TextDelta(&'a str),
    /// About to send an inference request carrying this many history items.
    Request(usize),
    /// A received reply, before validation.
    Response(&'a Response),
    Tool(ToolEvent<'a>),
}

pub struct Agent<C> {
    client: C,
    request: Request,
    tools: Option<(ToolRegistry, ToolContext)>,
}

impl Agent<ResponsesClient> {
    /// Explicit opt-in with real handlers. Empty registries are rejected, not
    /// advertised. No built-ins or terminal approval policy are supplied here.
    /// Each turn supplies a fresh cancellation token; the context token is replaced.
    pub fn with_tools(
        client: ResponsesClient,
        model: impl Into<String>,
        max_output_tokens: u32,
        registry: ToolRegistry,
        context: ToolContext,
    ) -> Result<Self, ApiError> {
        if registry.definitions().next().is_none() {
            return Err(ApiError::Configuration(
                "tool loop needs a nonempty registry",
            ));
        }
        let mut agent = Self::new(client, model, max_output_tokens);
        agent.tools = Some((registry, context));
        Ok(agent)
    }
}

impl<C: ModelClient> Agent<C> {
    pub fn new(client: C, model: impl Into<String>, max_output_tokens: u32) -> Self {
        Self {
            client,
            request: Request {
                model: model.into(),
                instructions: None,
                max_output_tokens,
                input: Vec::new(),
            },
            tools: None,
        }
    }

    /// The system prompt sent with every request (#55). It lives outside
    /// history, so `/compact`, `/new` and `/resume` keep it.
    pub fn set_instructions(&mut self, instructions: impl Into<String>) {
        self.request.instructions = Some(instructions.into());
    }

    pub fn history(&self) -> &[Item] {
        &self.request.input
    }

    /// Drop everything after the first `len` items: back to an earlier
    /// complete state, e.g. before a turn cancelled with Esc (#40).
    pub fn truncate_history(&mut self, len: usize) {
        self.request.input.truncate(len);
    }

    /// Continue a saved session (#41). History is native to one wire protocol.
    pub fn set_history(&mut self, items: Vec<Item>) {
        self.request.input = items;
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
        pending: &Request,
        cancellation: &Cancellation,
        events: &mut impl FnMut(AgentEvent<'_>),
    ) -> Result<Response, ApiError> {
        let registry = self.tools.as_ref().map(|(registry, _)| registry);
        let mut text = |delta: &str| events(AgentEvent::TextDelta(delta));
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => Err(ApiError::Cancelled),
            reply = self.client.stream(pending, registry, &mut text) => reply,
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
    ) -> Result<Response, ApiError> {
        if self.request.input.is_empty() {
            return Err(ApiError::InvalidInput("nothing to compact yet"));
        }
        let mut pending = self.request.clone();
        pending.input.push(user_message(prompt));
        events(AgentEvent::Request(pending.input.len()));
        let reply = self.infer(&pending, &cancellation, events).await?;
        events(AgentEvent::Response(&reply));
        reply.validate()?;
        if !output_text(&reply.output).any(|text| !text.trim().is_empty())
            || !responses::tool_calls(&reply.output)?.is_empty()
        {
            return Err(ApiError::InvalidResponse(
                "the summary must be text only; history is unchanged",
            ));
        }
        if reply.status != "completed" {
            return Err(ApiError::InvalidResponse(
                "the summary was cut off (raise max_tokens); history is unchanged",
            ));
        }
        self.request.input = vec![user_message(note)];
        self.request.input.extend(reply.output.iter().cloned());
        Ok(reply)
    }

    pub async fn send_message(&mut self, text: impl Into<String>) -> Result<Response, ApiError> {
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
    ) -> Result<Response, ApiError> {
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
    ) -> Result<Response, ApiError> {
        let text = text.into();
        if text.trim().is_empty() {
            return Err(ApiError::InvalidInput("message must not be blank"));
        }
        if self.request.model.trim().is_empty() || self.request.max_output_tokens == 0 {
            return Err(ApiError::Configuration(
                "turn needs a model and positive token limit",
            ));
        }
        let mut pending = self.request.clone();
        pending.input.push(user_message(text));
        let mut seen: HashSet<String> = responses::tool_calls(&self.request.input)?
            .into_iter()
            .map(|call| call.call_id)
            .collect();
        loop {
            events(AgentEvent::Request(pending.input.len()));
            // Only inference is dropped on cancellation, never dispatch/cleanup.
            let reply = self.infer(&pending, &cancellation, events).await?;
            events(AgentEvent::Response(&reply));
            reply.validate()?;
            web_search_events(&reply.output, events);
            let calls = responses::tool_calls(&reply.output)?;
            if calls.is_empty() {
                pending.input.extend(reply.output.iter().cloned());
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
            for text in output_text(&reply.output) {
                events(AgentEvent::AssistantText(text));
            }
            let results = registry
                .dispatch_all_with_events(&calls, &context, &mut |event| {
                    events(AgentEvent::Tool(event));
                })
                .await;
            // No await between finalization and the complete-round commit.
            pending.input.extend(reply.output);
            pending.input.extend(responses::tool_outputs(results));
            self.request = pending.clone();
            if cancellation.is_cancelled() {
                return Err(ApiError::Cancelled);
            }
        }
    }
}

/// The provider runs hosted searches (#54) before replying, so each
/// `web_search_call` is reported as a `web_search` tool call that already
/// finished: displayed, counted and logged like the local tools.
fn web_search_events(output: &[Item], events: &mut impl FnMut(AgentEvent<'_>)) {
    for item in output
        .iter()
        .filter(|item| item["type"] == "web_search_call")
    {
        let call = ToolCall {
            call_id: item["id"].as_str().unwrap_or_default().into(),
            name: "web_search".into(),
            arguments: item["action"].to_string(),
        };
        let outcome = if item["status"] == "completed" {
            ToolOutcome::Success {
                output: Value::Null,
            }
        } else {
            ToolOutcome::Failed {
                output: json!({"status": item["status"]}),
            }
        };
        events(AgentEvent::Tool(ToolEvent::Requested(&call)));
        events(AgentEvent::Tool(ToolEvent::Finished(&call, &outcome)));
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
    impl ModelClient for CancelOnReply {
        async fn create(&self, _: &Request) -> Result<Response, ApiError> {
            unreachable!("tool-enabled test uses the registry seam")
        }
        async fn create_with_tools(
            &self,
            _: &Request,
            _: &ToolRegistry,
        ) -> Result<Response, ApiError> {
            self.calls.set(self.calls.get() + 1);
            // Cancellation races acceptance of a VALID reply, after select's
            // cancellation branch was polled. Dispatch must finalize even here.
            self.cancellation.cancel();
            Ok(serde_json::from_value(json!({"id":"r", "model":"m", "status":"completed",
                "usage":{"input_tokens":1,"output_tokens":1},
                "output":[{"type":"function_call", "id":"fc", "call_id":"a", "name":"fake", "arguments":"{}"}]})).unwrap())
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
        let result: Value =
            serde_json::from_str(agent.history()[2]["output"].as_str().unwrap()).unwrap();
        assert_eq!(
            result,
            json!({"status":"interrupted", "output":null, "reason":"cancelled; not executed", "side_effects_uncertain":false})
        );
    }
}
