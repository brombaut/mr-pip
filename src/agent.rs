use crate::api::{
    AnthropicClient, Api, ApiError, Item, Request, Response, output_text, user_message,
};
use crate::{
    goals::{self, Goal},
    responses::{self, ResponsesClient},
    tools::{
        Approval, Cancellation, Confirmation, ToolCall, ToolContext, ToolDefinition, ToolEvent,
        ToolFuture, ToolOutcome, ToolRegistry, ToolResult,
    },
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    future::Future,
    sync::Arc,
    task::Poll,
};

/// A piece of a reply as it arrives.
pub enum Delta<'a> {
    /// Text to show (#62).
    Text(&'a str),
    /// This many characters of something never shown in pieces: reasoning, or
    /// a tool call's arguments (#120).
    Unseen(usize),
}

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

    /// The provider's model IDs, for `/model` (#88).
    fn models(&self) -> impl Future<Output = Result<Vec<String>, ApiError>> {
        async { Err(ApiError::Configuration("this client has no model list")) }
    }

    /// What the agent calls: `create`, or `create_with_tools` given a
    /// registry, with the reply's pieces passed to `delta` as they arrive (#62).
    /// Clients that cannot stream report nothing; the reply is the same.
    fn stream(
        &self,
        request: &Request,
        registry: Option<&ToolRegistry>,
        _delta: &mut dyn FnMut(Delta<'_>),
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

    async fn create_with_tools(
        &self,
        request: &Request,
        registry: &ToolRegistry,
    ) -> Result<Response, ApiError> {
        let tools = self.tools(registry.definitions());
        AnthropicClient::create_with_tools(self, request, &tools).await
    }

    async fn stream(
        &self,
        request: &Request,
        registry: Option<&ToolRegistry>,
        delta: &mut dyn FnMut(Delta<'_>),
    ) -> Result<Response, ApiError> {
        let tools = registry.map_or(Vec::new(), |registry| self.tools(registry.definitions()));
        AnthropicClient::stream(self, request, &tools, delta).await
    }

    async fn models(&self) -> Result<Vec<String>, ApiError> {
        AnthropicClient::models(self).await
    }
}

/// Both protocols at one `base_url` with one key (#149): each request goes
/// over its own `api`, else `default`, the crew's.
pub struct Wire {
    pub responses: ResponsesClient,
    pub anthropic: AnthropicClient,
    pub default: Api,
}

impl ModelClient for Wire {
    async fn create(&self, request: &Request) -> Result<Response, ApiError> {
        match request.api.unwrap_or(self.default) {
            Api::Responses => ModelClient::create(&self.responses, request).await,
            Api::Anthropic => ModelClient::create(&self.anthropic, request).await,
        }
    }

    async fn create_with_tools(
        &self,
        request: &Request,
        registry: &ToolRegistry,
    ) -> Result<Response, ApiError> {
        match request.api.unwrap_or(self.default) {
            Api::Responses => self.responses.create_with_tools(request, registry).await,
            Api::Anthropic => {
                ModelClient::create_with_tools(&self.anthropic, request, registry).await
            }
        }
    }

    async fn stream(
        &self,
        request: &Request,
        registry: Option<&ToolRegistry>,
        delta: &mut dyn FnMut(Delta<'_>),
    ) -> Result<Response, ApiError> {
        match request.api.unwrap_or(self.default) {
            Api::Responses => self.responses.stream(request, registry, delta).await,
            Api::Anthropic => ModelClient::stream(&self.anthropic, request, registry, delta).await,
        }
    }

    async fn models(&self) -> Result<Vec<String>, ApiError> {
        match self.default {
            Api::Responses => ModelClient::models(&self.responses).await,
            Api::Anthropic => ModelClient::models(&self.anthropic).await,
        }
    }
}

/// Intermediate text is emitted before dispatch; final text stays in the reply.
/// Observers run synchronously and must not panic or expose raw tool data.
#[derive(Clone, Copy)]
pub enum AgentEvent<'a> {
    AssistantText(&'a str),
    /// Reply text as it arrives (#62): display only, never logged or kept.
    /// The complete text still follows in `AssistantText` or the reply.
    TextDelta(&'a str),
    /// This many characters of the reply arrived that are not shown (#120):
    /// a sign of life, never logged.
    UnseenDelta(usize),
    /// About to send an inference request carrying this many history items.
    Request(usize),
    /// A received reply, before validation.
    Response(&'a Response),
    /// A steering message joined the history mid-turn (#146).
    Steered(&'a str),
    /// The request failed in a way worth trying again (#142): retry
    /// `attempt` of `api::RETRIES` goes out after `wait`.
    Retry {
        attempt: u32,
        wait: std::time::Duration,
        error: &'a str,
    },
    Tool(ToolEvent<'a>),
    /// Something a crew member did during a delegation (#76): its name and
    /// the event. Consumers tag or nest it; it never changes the main history.
    Crew(&'a str, &'a AgentEvent<'a>),
    /// A crew member's run starts, on this short task for the screen (#120).
    /// Shown, never logged: the `delegate` call has it.
    Task(&'a str),
    /// The run is over: `done`, `failed` or `stopped` (#120).
    Stopped(&'static str),
    /// A crew member's whole history when it stops. Logged, never shown.
    Transcript(&'a [Item]),
    /// History was compacted automatically before or during a turn (#112):
    /// why, and the whole history now. Logged as a `compact` line.
    Compacted {
        reason: &'a str,
        items: &'a [Item],
    },
}

pub struct Agent<C> {
    client: C,
    request: Request,
    tools: Option<(ToolRegistry, ToolContext)>,
    crew: Vec<Role>,
    /// The crew's histories, for follow-ups (#116).
    kept: RefCell<Kept>,
    /// The user's goals as Mr. Pip last set them (#123). Outside history, so
    /// cancelling and compacting leave them alone.
    goals: Vec<Goal>,
    /// Messages the user sent to steer the turn (#146): each joins the
    /// history after the round of tool calls running when it came.
    steering: Steering,
}

/// Where the terminal puts steering messages for the turn to pick up (#146).
pub type Steering = Arc<std::sync::Mutex<std::collections::VecDeque<String>>>;

impl<C: ModelClient> Agent<C> {
    /// Explicit opt-in with real handlers. Empty registries are rejected, not
    /// advertised. No built-ins or terminal approval policy are supplied here.
    /// Each turn supplies a fresh cancellation token; the context token is replaced.
    pub fn with_tools(
        client: C,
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
                api: None,
            },
            tools: None,
            crew: Vec::new(),
            kept: RefCell::default(),
            goals: Vec::new(),
            steering: Steering::default(),
        }
    }

    /// Who `delegate` can hand work to (#76). Empty: no delegation. The
    /// `delegate` tool then names exactly these, and describes the user's
    /// own members (#125).
    pub fn set_crew(&mut self, crew: Vec<Role>) {
        self.crew = crew;
        let Some((registry, _)) = &mut self.tools else {
            return;
        };
        let Some(definition) = registry.definition_mut("delegate") else {
            return;
        };
        let names: Vec<&str> = self.crew.iter().map(|role| role.name).collect();
        definition.input_schema["properties"]["agent"]["enum"] = json!(names);
        definition.description = DELEGATE.to_owned();
        let custom: Vec<String> = self
            .crew
            .iter()
            .filter_map(|role| {
                let custom = role.custom.as_ref()?;
                let tools = if role.registry.is_some() {
                    "read-only"
                } else {
                    "no tools"
                };
                Some(format!("- {} ({tools}): {}", role.name, custom.description))
            })
            .collect();
        if !custom.is_empty() {
            definition.description += "\n\nThe user's own crew members take the same four-field brief as socks; call one when its description fits the work:\n";
            definition.description += &custom.join("\n");
        }
    }

    /// Replace the user's own members (#125), keeping the built-in crew.
    pub fn set_custom_crew(&mut self, custom: Vec<Role>) {
        let mut crew = std::mem::take(&mut self.crew);
        crew.retain(|role| role.custom.is_none());
        crew.extend(custom);
        self.set_crew(crew);
    }

    /// Who `delegate` can hand work to, for `/crew` (#105).
    pub fn crew(&self) -> &[Role] {
        &self.crew
    }

    /// A crew member's model from the next delegation on (#87); `None`: the
    /// orchestrator's. No such member (tools off): nothing to change.
    pub fn set_role_model(&mut self, name: &str, model: Option<String>) {
        if let Some(role) = self.crew.iter_mut().find(|role| role.name == name) {
            role.model = model;
        }
    }

    /// The system prompt sent with every request (#55). It lives outside
    /// history, so `/compact`, `/new` and `/resume` keep it.
    pub fn set_instructions(&mut self, instructions: impl Into<String>) {
        self.request.instructions = Some(instructions.into());
    }

    /// The system prompt, for `/context` (#110).
    pub fn instructions(&self) -> Option<&str> {
        self.request.instructions.as_deref()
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
    /// The crew's histories go: nothing in `items` can follow them up (#116).
    /// So do the goals; a resumed session sets its own (#123).
    pub fn set_history(&mut self, items: Vec<Item>) {
        self.request.input = items;
        self.kept.take();
        self.goals.clear();
    }

    /// Add a user message that gets no reply of its own (#123).
    pub fn note(&mut self, text: &str) {
        self.request.input.push(user_message(text));
    }

    /// The user's goals for this session (#123).
    pub fn goals(&self) -> &[Goal] {
        &self.goals
    }

    /// Goals already done stay done without another review (#127).
    pub fn set_goals(&mut self, goals: Vec<Goal>) {
        self.kept.borrow_mut().done = done_goals(&goals);
        self.goals = goals;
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

    /// What the provider offers, not necessarily what the account can use.
    pub async fn models(&self) -> Result<Vec<String>, ApiError> {
        self.client.models().await
    }

    /// Used from the next request on (#44).
    pub fn set_model(&mut self, model: impl Into<String>) {
        self.request.model = model.into();
    }

    /// Mr. Pip's own protocol (#149); `None` is the client's.
    pub fn set_api(&mut self, api: Option<Api>) {
        self.request.api = api;
    }

    pub fn api(&self) -> Option<Api> {
        self.request.api
    }

    /// The steering queue (#146): push to it while a turn runs. What the
    /// turn hasn't taken when it ends is still there.
    pub fn steering(&self) -> Steering {
        self.steering.clone()
    }

    /// Replace history with the model's summary of it (#46): one request with
    /// `prompt` appended, then history becomes `note` and the reply. The last
    /// `keep` user turns stay verbatim after it (#112), unless nothing older
    /// is left to summarize. History is
    /// untouched unless a complete text-only reply comes back. Tools stay
    /// declared so native history with calls is valid, but a call is refused.
    pub async fn compact(
        &mut self,
        prompt: &str,
        note: &str,
        keep: usize,
        cancellation: Cancellation,
        events: &mut impl FnMut(AgentEvent<'_>),
    ) -> Result<Response, ApiError> {
        if self.request.input.is_empty() {
            return Err(ApiError::InvalidInput("nothing to compact yet"));
        }
        let split = kept_turns(&self.request.input, keep, note);
        let mut pending = self.request.clone();
        let kept = pending.input.split_off(split);
        pending.input.push(user_message(prompt));
        events(AgentEvent::Request(pending.input.len()));
        let registry = self.tools.as_ref().map(|(registry, _)| registry);
        let reply = infer(&self.client, registry, &pending, &cancellation, events).await?;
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
        // The goals word for word, not as the summary tells them (#123).
        let note = match self.goals.is_empty() {
            true => note.to_owned(),
            false => format!(
                "{note}\n\nThe goals list at that point:\n{}",
                goals::text(&self.goals, "\n")
            ),
        };
        self.request.input = vec![user_message(note)];
        self.request.input.extend(reply.output.iter().cloned());
        self.request.input.extend(kept);
        Ok(reply)
    }

    pub async fn send_message(&mut self, text: impl Into<String>) -> Result<Response, ApiError> {
        self.send_message_with_cancellation(text, Cancellation::default())
            .await
    }

    /// Stage inference; commit only valid text or complete call/output rounds.
    /// Cancel using the token and AWAIT this future: dropping active handlers
    /// cannot finalize side effects/history. Only an unanswered request is retried (#142); no tool replay.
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
        let tools = self
            .tools
            .as_ref()
            .map(|(registry, context)| (registry, context));
        let goals = &mut self.goals;
        let mut events = |event: AgentEvent<'_>| {
            if let Some(list) = goals::set_by(&event) {
                *goals = list;
            }
            events(event);
        };
        rounds(
            &self.client,
            &mut self.request,
            text.into(),
            tools,
            (&self.crew, &self.kept),
            usize::MAX,
            (&cancellation, Some(&self.steering)),
            &mut events,
        )
        .await
    }
}

/// Where the last `keep` user turns start, so a compaction keeps them (#112).
/// The whole history when nothing older is left to summarize but an earlier
/// summary (`note` and its reply).
fn kept_turns(items: &[Item], keep: usize, note: &str) -> usize {
    let starts: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| item["type"] == "message" && item["role"] == "user")
        .map(|(index, _)| index)
        .collect();
    let Some(&start) = starts.len().checked_sub(keep).and_then(|i| starts.get(i)) else {
        return items.len();
    };
    let summary_only =
        starts[0] == 0 && starts.get(1) == Some(&start) && is_summary_note(&items[0], note);
    if keep == 0 || start == 0 || summary_only {
        items.len()
    } else {
        start
    }
}

/// `note` opens a compacted history, with the goals after it if any (#123).
fn is_summary_note(item: &Item, note: &str) -> bool {
    item["content"][0]["text"]
        .as_str()
        .is_some_and(|text| text.starts_with(note))
}

/// One inference request; only it is dropped on cancellation. A request
/// never answered (429, 5xx, a failed connection) is sent again after a wait
/// (#142), unless part of a reply already arrived. Esc ends the wait at once.
async fn infer<C: ModelClient>(
    client: &C,
    registry: Option<&ToolRegistry>,
    pending: &Request,
    cancellation: &Cancellation,
    events: &mut dyn FnMut(AgentEvent<'_>),
) -> Result<Response, ApiError> {
    let mut attempt = 0;
    loop {
        let mut streamed = false;
        let reply = {
            let mut delta = |delta: Delta<'_>| {
                streamed = true;
                events(match delta {
                    Delta::Text(text) => AgentEvent::TextDelta(text),
                    Delta::Unseen(chars) => AgentEvent::UnseenDelta(chars),
                })
            };
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => Err(ApiError::Cancelled),
                reply = client.stream(pending, registry, &mut delta) => reply,
            }
        };
        attempt += 1;
        let wait = match &reply {
            Err(error) if !streamed && attempt <= crate::api::RETRIES => error.retry_wait(attempt),
            _ => None,
        };
        let (Some(wait), Err(error)) = (wait, &reply) else {
            return reply;
        };
        events(AgentEvent::Retry {
            attempt,
            wait,
            error: &error.to_string(),
        });
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(ApiError::Cancelled),
            _ = tokio::time::sleep(wait) => {}
        }
    }
}

/// The tool loop, shared by the orchestrator and its crew. `request` is the
/// committed state: it only ever gains valid text or complete call/output
/// rounds. `crew`: who `delegate` reaches, and their kept histories. `cap` is
/// the most inference requests allowed.
#[allow(clippy::too_many_arguments)]
async fn rounds<C: ModelClient>(
    client: &C,
    request: &mut Request,
    text: String,
    tools: Option<(&ToolRegistry, &ToolContext)>,
    (crew, kept): (&[Role], &RefCell<Kept>),
    cap: usize,
    (cancellation, steering): (&Cancellation, Option<&Steering>),
    events: &mut dyn FnMut(AgentEvent<'_>),
) -> Result<Response, ApiError> {
    if text.trim().is_empty() {
        return Err(ApiError::InvalidInput("message must not be blank"));
    }
    if request.model.trim().is_empty() || request.max_output_tokens == 0 {
        return Err(ApiError::Configuration(
            "turn needs a model and positive token limit",
        ));
    }
    let mut pending = request.clone();
    pending.input.push(user_message(text));
    let mut seen: HashSet<String> = responses::tool_calls(&request.input)?
        .into_iter()
        .map(|call| call.call_id)
        .collect();
    // The last call and how many times in a row it was made (#141).
    let mut last: (String, String, usize) = Default::default();
    for round in 0.. {
        if round == cap {
            return Err(ApiError::OutOfTurns);
        }
        events(AgentEvent::Request(pending.input.len()));
        // Only inference is dropped on cancellation, never dispatch/cleanup.
        let registry = tools.map(|(registry, _)| registry);
        let reply = infer(client, registry, &pending, cancellation, events).await?;
        events(AgentEvent::Response(&reply));
        reply.validate()?;
        web_search_events(&reply.output, events);
        let calls = responses::tool_calls(&reply.output)?;
        if calls.is_empty() {
            pending.input.extend(reply.output.iter().cloned());
            *request = pending;
            return Ok(reply);
        }
        let Some((registry, template)) = tools else {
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
        let so_far: Vec<&Item> = pending.input.iter().chain(&reply.output).collect();
        let repeats: Vec<usize> = calls
            .iter()
            .map(|call| {
                if (&last.0, &last.1) == (&call.name, &call.arguments) {
                    last.2 += 1;
                } else {
                    last = (call.name.clone(), call.arguments.clone(), 1);
                }
                last.2
            })
            .collect();
        // Delegations in a row to crew members who only read run at the same
        // time (#116); any other call runs alone, so there is never more than
        // one writer (#76).
        let mut results = Vec::with_capacity(calls.len());
        let mut rest = &calls[..];
        while let Some(first) = rest.first() {
            let parallel = |call: &ToolCall| reads_only(crew, call);
            let size = match parallel(first) {
                true => rest.iter().take_while(|call| parallel(call)).count(),
                false => 1,
            };
            let start = calls.len() - rest.len();
            let (batch, tail) = rest.split_at(size);
            rest = tail;
            // Let terminal shutdown signal the token even when preceding
            // handlers complete immediately.
            tokio::task::yield_now().await;
            for call in batch {
                events(AgentEvent::Tool(ToolEvent::Requested(call)));
            }
            let shared = RefCell::new(&mut *events);
            let (shared, context, pending, so_far) = (&shared, &context, &pending, &so_far);
            let runs = batch
                .iter()
                .zip(&repeats[start..])
                .map(|(call, &times)| async move {
                    let mut events = |event: AgentEvent<'_>| (shared.borrow_mut())(event);
                    let stopped = match times {
                        0..REPEATS => None,
                        _ => stuck(call, times, context).await,
                    };
                    let stopped = stopped.or_else(|| unconfirmed(crew, kept, call));
                    let result = if let Some(outcome) = stopped {
                        ToolResult {
                            call_id: call.call_id.clone(),
                            outcome,
                        }
                    } else if call.name == "delegate"
                        && !crew.is_empty()
                        && !cancellation.is_cancelled()
                    {
                        let outcome = delegate(
                            client,
                            (crew, kept),
                            call,
                            pending,
                            so_far,
                            context,
                            &mut events,
                        );
                        ToolResult {
                            call_id: call.call_id.clone(),
                            outcome: outcome.await,
                        }
                    } else {
                        registry.dispatch(call, context).await
                    };
                    let finished = AgentEvent::Tool(ToolEvent::Finished(call, &result.outcome));
                    if let Some(goals) = goals::set_by(&finished) {
                        kept.borrow_mut().done = done_goals(&goals);
                    }
                    events(finished);
                    result
                });
            results.extend(join_all(runs).await);
        }
        // No await between finalization and the complete-round commit.
        pending.input.extend(reply.output);
        pending.input.extend(responses::tool_outputs(results));
        *request = pending.clone();
        if cancellation.is_cancelled() {
            return Err(ApiError::Cancelled);
        }
        // Steering (#146): after this round's results, before the next request.
        let steered: Vec<String> = steering
            .map(|queue| queue.lock().expect("steering lock").drain(..).collect())
            .unwrap_or_default();
        for text in steered {
            events(AgentEvent::Steered(&text));
            pending.input.push(user_message(text));
            *request = pending.clone();
        }
    }
    unreachable!("the loop only ends by returning")
}

/// The same call this many times in a row asks the user first (#141).
const REPEATS: usize = 3;

/// Asks the user whether to run a call made `times` times in a row (#141);
/// `None` to run it. A loop guard, not a permission: it asks under `--purr`
/// and `--dangerously-purr` too (the frontend knows it by `repeat`).
async fn stuck(call: &ToolCall, times: usize, context: &ToolContext) -> Option<ToolOutcome> {
    let action = format!(
        "repeat ({times} times in a row):\n{} {}",
        call.name, call.arguments
    );
    match context.confirm(action).await {
        Approval::Approved => None,
        Approval::Cancelled => Some(ToolOutcome::not_executed()),
        _ => Some(ToolOutcome::Rejected {
            reason: format!(
                "not run: you made this same call {times} times in a row and the user stopped it. \
                 Change your approach, or say what is blocking you."
            ),
        }),
    }
}

/// A crew member the orchestrator can delegate to (#76). What a role may do
/// is fixed here, by the tools it is given, not by its prompt.
pub struct Role {
    pub name: &'static str,
    pub instructions: String,
    /// `None`: whatever model the orchestrator is on.
    pub model: Option<String>,
    /// `None`: the crew's protocol, not Mr. Pip's (#149).
    pub api: Option<Api>,
    /// `None`: no tools at all. Never holds `delegate`, so depth stays 1.
    pub registry: Option<ToolRegistry>,
    /// One the user added (#125); `None` for the built-in crew.
    pub custom: Option<Custom>,
}

/// What a user's own crew member adds to a [`Role`] (#125).
pub struct Custom {
    /// What Mr. Pip reads to decide when to call it.
    pub description: String,
    /// The config file that defines it.
    pub source: &'static str,
}

/// The most inference requests one delegation may make.
pub const MAX_CREW_ROUNDS: usize = 40;

/// Tools that change things. Only mittens has them all (chester has
/// edit_file, #140); either runs alone (#116).
pub const WRITERS: [&str; 2] = ["bash", "edit_file"];

/// A `delegate` call to a crew member without `WRITERS`, which may run
/// alongside others (#116).
fn reads_only(crew: &[Role], call: &ToolCall) -> bool {
    let Ok(input) = serde_json::from_str::<Value>(&call.arguments) else {
        return false;
    };
    call.name == "delegate"
        && crew.iter().any(|role| {
            input["agent"] == role.name
                && role
                    .registry
                    .iter()
                    .flat_map(ToolRegistry::definitions)
                    .all(|tool| !WRITERS.contains(&tool.name.as_str()))
        })
}

/// Each delegation's history by id (#116), so the orchestrator can follow up
/// with the same crew member: `socks#1`, `socks#2`, `mittens#1`... The id also
/// names the run on screen, in the log and in its approvals.
/// ponytail: kept in memory for the session, none dropped; evict the oldest
/// if long sessions grow too big.
#[derive(Default)]
pub struct Kept {
    /// Out while that run is going again, so two follow-ups can't share it.
    runs: HashMap<String, Request>,
    /// How many runs each crew member has had.
    issued: HashMap<&'static str, usize>,
    /// The goal each of the observer's runs reviews (#127), by run id.
    reviewing: HashMap<String, String>,
    /// Goals, by their exact text, the observer confirmed are done.
    confirmed: HashSet<String>,
    /// Goals already marked done, which stay done without another review.
    done: HashSet<String>,
}

/// The plan observer (#127): with it on the crew, a goal is marked done only
/// once it has confirmed that goal, word for word.
pub const OBSERVER: &str = "stan";

fn done_goals(goals: &[Goal]) -> HashSet<String> {
    goals
        .iter()
        .filter(|goal| goal.status == goals::Status::Done)
        .map(|goal| goal.goal.trim().to_owned())
        .collect()
}

/// A `goals` call that marks a goal done the observer hasn't confirmed is
/// refused whole (#127), so both Mr. Pip and the observer agree first. A
/// reworded goal is a new goal: an earlier confirmation doesn't carry over.
fn unconfirmed(crew: &[Role], kept: &RefCell<Kept>, call: &ToolCall) -> Option<ToolOutcome> {
    if call.name != "goals" || !crew.iter().any(|role| role.name == OBSERVER) {
        return None;
    }
    let goals = goals::parse(&call.arguments)?;
    let kept = kept.borrow();
    let missing: Vec<String> = goals
        .iter()
        .filter(|goal| goal.status == goals::Status::Done)
        .map(|goal| goal.goal.trim())
        .filter(|goal| !kept.done.contains(*goal) && !kept.confirmed.contains(*goal))
        .map(|goal| format!("\"{goal}\""))
        .collect();
    (!missing.is_empty()).then(|| ToolOutcome::Rejected {
        reason: format!(
            "the list is unchanged: {OBSERVER} hasn't confirmed {}. Delegate to {OBSERVER} \
             with `goal` set to the goal's exact text, `done` to what finishing it means, \
             and `context` to the evidence (checks run, what changed, crew reports); mark \
             it done once {OBSERVER} confirms. A goal the user dropped isn't done: take it \
             out of the list instead.",
            missing.join(", ")
        ),
    })
}

impl Kept {
    fn issue(&mut self, name: &'static str) -> String {
        let count = self.issued.entry(name).or_default();
        *count += 1;
        format!("{name}#{count}")
    }

    /// `name`'s run `id`, if it is kept and not going already.
    fn take(&mut self, name: &str, id: &str) -> Option<Request> {
        (id.split('#').next() == Some(name))
            .then(|| self.runs.remove(id))
            .flatten()
    }
}

/// Polls each future on this task until all are done; the outputs come back
/// in order. Tokio's joins need `Send + 'static` futures, which these aren't.
async fn join_all<F: Future>(futures: impl Iterator<Item = F>) -> Vec<F::Output> {
    let mut futures: Vec<_> = futures.map(|future| (Box::pin(future), None)).collect();
    std::future::poll_fn(|cx| {
        let mut waiting = false;
        for (future, output) in &mut futures {
            if output.is_none() {
                match future.as_mut().poll(cx) {
                    Poll::Ready(value) => *output = Some(value),
                    Poll::Pending => waiting = true,
                }
            }
        }
        if waiting {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
    futures
        .into_iter()
        .filter_map(|(_, output)| output)
        .collect()
}

/// A crew member's approvals, asked in its name (#116): with several running
/// at once, the prompt says whose action it is.
struct Asker(String, Arc<dyn Confirmation>);

impl Confirmation for Asker {
    fn confirm(&self, action: String) -> ToolFuture<Approval> {
        self.1.confirm_for(&self.0, action)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Delegation {
    /// Who gets the task.
    agent: String,
    /// Always: what they are doing, in three to eight words, for the user's
    /// screen ("Finding where tool lines are printed"). They don't see it.
    #[serde(default)]
    task: String,
    /// A brief (everyone but garfield and cheshire): what to find out or change.
    #[serde(default)]
    goal: String,
    /// A brief: what they need to know that they can't cheaply discover.
    #[serde(default)]
    context: String,
    /// A brief: what counts as finished.
    #[serde(default)]
    done: String,
    /// A brief: what to send back.
    #[serde(default)]
    report: String,
    /// garfield: the full text of the plan, spec or diff to review.
    #[serde(default)]
    artifact: String,
    /// cheshire: what you want advice on.
    #[serde(default)]
    question: String,
    /// Any crew member, to follow up: the id from an earlier report. That
    /// crew member gets `message` with its context intact; other fields are ignored.
    #[serde(default, rename = "continue")]
    follow_up: String,
    /// With continue: what to tell them.
    #[serde(default)]
    message: String,
}

/// `delegate`'s description; [`Agent::set_crew`] adds the user's members.
const DELEGATE: &str = include_str!("../prompts/tools/delegate.md").trim_ascii_end();

/// Declares `delegate` to the model. The agent loop runs it, not this handler.
pub fn register_delegate(registry: &mut ToolRegistry) -> Result<(), &'static str> {
    registry.register::<Delegation, _, _>("delegate", DELEGATE, |_, _| async {
        ToolOutcome::error("delegation is not available here")
    })
}

/// The conversation as plain text, for the advisor: it works on any model,
/// where replaying native history on another model would not.
/// ponytail: no overall size cap; add one if a long session overflows the advisor.
fn transcript(items: &[&Item]) -> String {
    let cut = |text: &str| text.chars().take(2000).collect::<String>();
    let lines: Vec<String> = items
        .iter()
        .filter_map(|item| match item["type"].as_str()? {
            "message" => {
                let parts = item["content"].as_array()?;
                let text: Vec<&str> = parts
                    .iter()
                    .filter_map(|part| part["text"].as_str())
                    .collect();
                Some(format!("{}: {}", item["role"].as_str()?, text.join("\n")))
            }
            "function_call" => Some(format!(
                "tool call {}: {}",
                item["name"].as_str()?,
                cut(item["arguments"].as_str()?)
            )),
            "function_call_output" => {
                Some(format!("tool result: {}", cut(item["output"].as_str()?)))
            }
            _ => None,
        })
        .collect();
    lines.join("\n\n")
}

/// Run one crew member to completion in its own context and return its last
/// message. Any failure is a plain error for the orchestrator to deal with.
/// The history is kept under the run's id for a follow-up (#116).
async fn delegate<C: ModelClient>(
    client: &C,
    (crew, kept): (&[Role], &RefCell<Kept>),
    call: &ToolCall,
    parent: &Request,
    so_far: &[&Item],
    context: &ToolContext,
    events: &mut dyn FnMut(AgentEvent<'_>),
) -> ToolOutcome {
    let Ok(brief) = serde_json::from_str::<Delegation>(&call.arguments) else {
        return ToolOutcome::error(
            "invalid delegate input: give agent and the fields that agent takes, as strings",
        );
    };
    let Some(role) = crew.iter().find(|role| role.name == brief.agent) else {
        let names: Vec<&str> = crew.iter().map(|role| role.name).collect();
        return ToolOutcome::error(format!(
            "no crew member named {}; the crew is {}",
            brief.agent,
            names.join(", ")
        ));
    };
    let name = role.name;
    // Garfield and Cheshire take one field; everyone else a brief (#125).
    let fields: &[(&str, &str)] = match name {
        _ if !brief.follow_up.is_empty() => &[("message", &brief.message)],
        "garfield" => &[("artifact", &brief.artifact)],
        "cheshire" => &[("question", &brief.question)],
        _ => &[
            ("goal", &brief.goal),
            ("context", &brief.context),
            ("done", &brief.done),
            ("report", &brief.report),
        ],
    };
    let missing: Vec<&str> = fields
        .iter()
        .filter(|(_, value)| value.trim().is_empty())
        .map(|(field, _)| *field)
        .collect();
    if !missing.is_empty() {
        return ToolOutcome::error(format!(
            "{name} was not started: these fields are required and were empty: {}",
            missing.join(", ")
        ));
    }
    let task = [&brief.task, &brief.goal, &brief.question, &brief.message]
        .into_iter()
        .find(|text| !text.trim().is_empty())
        .map_or("Reviewing", |text| text.trim())
        .to_owned();
    let (id, mut request, message) = if brief.follow_up.is_empty() {
        let message = match name {
            "garfield" => brief.artifact,
            "cheshire" => format!(
                "# Question\n{}\n\n# The conversation so far\n{}",
                brief.question,
                transcript(so_far)
            ),
            _ => format!(
                "# Goal\n{}\n\n# Context\n{}\n\n# Done when\n{}\n\n# Report back\n{}",
                brief.goal, brief.context, brief.done, brief.report
            ),
        };
        let request = Request {
            model: String::new(),
            instructions: Some(role.instructions.clone()),
            max_output_tokens: 0,
            input: Vec::new(),
            api: None,
        };
        let id = kept.borrow_mut().issue(role.name);
        if name == OBSERVER {
            let goal = brief.goal.trim().to_owned();
            kept.borrow_mut().reviewing.insert(id.clone(), goal);
        }
        (id, request, message)
    } else {
        let Some(request) = kept.borrow_mut().take(name, &brief.follow_up) else {
            return ToolOutcome::error(format!(
                "no {name} run {} to follow up: use the id from one of its reports, \
                 not one still running; or brief a new one",
                brief.follow_up
            ));
        };
        (brief.follow_up, request, brief.message)
    };
    // Settings as they are now, as for a new run (#87).
    request.model = role.model.clone().unwrap_or_else(|| parent.model.clone());
    request.api = role.api;
    request.max_output_tokens = parent.max_output_tokens;
    let mut tagged = |event: AgentEvent<'_>| events(AgentEvent::Crew(&id, &event));
    tagged(AgentEvent::Task(&task));
    let mut context = context.clone();
    context.confirmation = context
        .confirmation
        .take()
        .map(|inner| -> Arc<dyn Confirmation> { Arc::new(Asker(id.clone(), inner)) });
    // Boxed: `rounds` calls this function.
    let reply = Box::pin(rounds(
        client,
        &mut request,
        message,
        role.registry.as_ref().map(|registry| (registry, &context)),
        (&[], kept),
        MAX_CREW_ROUNDS,
        (&context.cancellation, None),
        &mut tagged,
    ))
    .await;
    tagged(AgentEvent::Transcript(&request.input));
    tagged(AgentEvent::Stopped(match &reply {
        Ok(_) => "done",
        Err(ApiError::Cancelled) => "stopped",
        Err(_) => "failed",
    }));
    kept.borrow_mut().runs.insert(id.clone(), request);
    match reply {
        Ok(reply) => {
            let report = output_text(&reply.output).collect::<Vec<_>>().join("\n");
            // Only a finished review that opens with its verdict counts (#127).
            if name == OBSERVER && report.trim_start().starts_with("CONFIRMED") {
                let mut kept = kept.borrow_mut();
                if let Some(goal) = kept.reviewing.get(&id).cloned() {
                    kept.confirmed.insert(goal);
                }
            }
            ToolOutcome::Success {
                output: json!({"id": id, "report": report}),
            }
        }
        Err(ApiError::Cancelled) => ToolOutcome::Interrupted {
            output: Value::Null,
            reason: "cancelled".into(),
            side_effects_uncertain: matches!(name, "mittens" | "chester"),
        },
        Err(error) => ToolOutcome::error(format!(
            "{id} stopped without a report: {error}. Its work so far is kept: continue {id} to pick it up"
        )),
    }
}

/// The provider runs hosted searches (#54) before replying, so each
/// `web_search_call` is reported as a `web_search` tool call that already
/// finished: displayed, counted and logged like the local tools.
fn web_search_events(output: &[Item], events: &mut dyn FnMut(AgentEvent<'_>)) {
    // Anthropic's are `server_tool_use` blocks in the message (#149).
    for block in output
        .iter()
        .filter_map(|item| item["content"].as_array())
        .flatten()
        .filter(|block| block["type"] == "server_tool_use" && block["name"] == "web_search")
    {
        let call = ToolCall {
            call_id: block["id"].as_str().unwrap_or_default().into(),
            name: "web_search".into(),
            arguments: block["input"].to_string(),
        };
        let outcome = ToolOutcome::Success {
            output: Value::Null,
        };
        events(AgentEvent::Tool(ToolEvent::Requested(&call)));
        events(AgentEvent::Tool(ToolEvent::Finished(&call, &outcome)));
    }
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

#[cfg(test)]
mod crew_tests {
    use super::*;
    use std::cell::RefCell;

    /// Answers from a closure and records (model, declared tool names).
    struct Scripted<F>(F, RefCell<Vec<(String, Vec<String>)>>);
    impl<F: Fn(&Request) -> Value> ModelClient for Scripted<F> {
        async fn create(&self, request: &Request) -> Result<Response, ApiError> {
            self.1
                .borrow_mut()
                .push((request.model.clone(), Vec::new()));
            Ok(serde_json::from_value(self.0(request)).unwrap())
        }
        async fn create_with_tools(
            &self,
            request: &Request,
            registry: &ToolRegistry,
        ) -> Result<Response, ApiError> {
            let names = registry
                .definitions()
                .map(|tool| tool.name.clone())
                .collect();
            self.1.borrow_mut().push((request.model.clone(), names));
            Ok(serde_json::from_value(self.0(request)).unwrap())
        }
    }

    fn reply(output: Value) -> Value {
        json!({"id":"r", "model":"m", "status":"completed", "output":output,
            "usage":{"input_tokens":1,"output_tokens":1}})
    }
    fn call(id: &str, name: &str, arguments: Value) -> Value {
        json!({"type":"function_call", "id":format!("fc_{id}"), "call_id":id, "name":name,
            "arguments":arguments.to_string()})
    }
    fn text(text: &str) -> Value {
        json!([{"type":"message", "role":"assistant", "content":[{"type":"output_text", "text":text}]}])
    }
    #[derive(Deserialize, JsonSchema)]
    struct Empty {}
    fn registry(names: &[&str]) -> ToolRegistry {
        let mut registry = ToolRegistry::default();
        for name in names {
            match *name {
                "delegate" => register_delegate(&mut registry).unwrap(),
                name => registry
                    .register(name, "fake", |_: Empty, _| async {
                        ToolOutcome::Success {
                            output: Value::Null,
                        }
                    })
                    .unwrap(),
            }
        }
        registry
    }

    /// #125: a user's own member is named in `delegate`'s schema and
    /// description, takes socks' brief on its own model, and goes when the
    /// config drops it; an unknown name is refused with the roster.
    #[tokio::test]
    async fn the_users_own_members_are_delegated_to_like_socks() {
        let client = Scripted(
            |request: &Request| {
                let last = request.input.last().unwrap();
                reply(match (request.model.as_str(), request.input.len()) {
                    ("main", 1) => json!([
                        call(
                            "a",
                            "delegate",
                            json!({"agent":"felix", "goal":"g", "context":"c", "done":"d", "report":"r"})
                        ),
                        call(
                            "b",
                            "delegate",
                            json!({"agent":"tom", "goal":"g", "context":"c", "done":"d", "report":"r"})
                        ),
                    ]),
                    ("main", _) => text("all done"),
                    ("felix-model", _) => {
                        let brief = last["content"][0]["text"].as_str().unwrap();
                        assert!(brief.starts_with("# Goal\ng"), "{brief}");
                        assert_eq!(request.instructions.as_deref(), Some("felix rules"));
                        text("looks safe")
                    }
                    (model, _) => panic!("unexpected model {model}"),
                })
            },
            RefCell::new(Vec::new()),
        );
        let mut agent = Agent::new(client, "main", 256);
        agent.tools = Some((
            registry(&["delegate"]),
            ToolContext {
                workspace: "/unused".into(),
                confirmation: None,
                cancellation: Cancellation::default(),
            },
        ));
        let socks = Role {
            name: "socks",
            instructions: "socks rules".into(),
            model: None,
            api: None,
            registry: None,
            custom: None,
        };
        let felix = || Role {
            name: "felix",
            instructions: "felix rules".into(),
            model: Some("felix-model".into()),
            api: None,
            registry: None,
            custom: Some(Custom {
                description: "Reviews SQL migrations".into(),
                source: ".mrpip/config",
            }),
        };
        agent.set_crew(vec![socks]);
        agent.set_custom_crew(vec![felix()]);
        let delegate = |agent: &Agent<_>| {
            let tool = agent
                .tool_definitions()
                .find(|tool| tool.name == "delegate");
            let tool = tool.unwrap();
            (
                tool.input_schema["properties"]["agent"]["enum"].clone(),
                tool.description.clone(),
            )
        };
        let (names, description) = delegate(&agent);
        assert_eq!(names, json!(["socks", "felix"]));
        assert!(
            description.ends_with("- felix (no tools): Reviews SQL migrations"),
            "{description}"
        );
        agent.send_message("go").await.unwrap();
        let outputs: Vec<String> = agent.history()[3..5]
            .iter()
            .map(|item| item["output"].as_str().unwrap().to_owned())
            .collect();
        assert!(
            outputs[0].contains("looks safe") && outputs[0].contains("felix#1"),
            "{outputs:?}"
        );
        assert!(
            outputs[1].contains("no crew member named tom; the crew is socks, felix"),
            "{outputs:?}"
        );
        // The config drops felix: the built-in crew stays.
        agent.set_custom_crew(Vec::new());
        let names: Vec<&str> = agent.crew().iter().map(|role| role.name).collect();
        assert_eq!(names, ["socks"]);
        let (names, description) = delegate(&agent);
        assert_eq!(names, json!(["socks"]));
        assert!(!description.contains("felix"));
    }

    /// #127: with stan on the crew, a goal is marked done only once stan
    /// confirms that exact goal. Not done, or reworded since: refused.
    #[tokio::test]
    async fn a_goal_is_done_only_once_stan_confirms_it() {
        let set = |id: &str, goal: &str, status: &str| {
            json!([call(
                id,
                "goals",
                json!({"goals": [{"goal": goal, "status": status}]})
            )])
        };
        let review = |id: &str| {
            json!([call(
                id,
                "delegate",
                json!({"agent": "stan", "goal": "Ship it",
                "context": "tests pass", "done": "released", "report": "verdict"})
            )])
        };
        let reviews = std::cell::Cell::new(0);
        let client = Scripted(
            move |request: &Request| {
                reply(match (request.model.as_str(), request.input.len()) {
                    ("stan-model", _) => {
                        reviews.set(reviews.get() + 1);
                        text(if reviews.get() == 1 {
                            "NOT DONE\nno release"
                        } else {
                            "CONFIRMED"
                        })
                    }
                    (_, 1) => set("a", "Ship it", "active"),
                    (_, 3) => set("b", "Ship it", "done"),
                    (_, 5) => review("c"),
                    (_, 7) => set("d", "Ship it", "done"),
                    (_, 9) => review("e"),
                    (_, 11) => set("f", "Ship it", "done"),
                    (_, 13) => set("g", "Ship it with docs", "done"),
                    _ => text("done"),
                })
            },
            RefCell::new(Vec::new()),
        );
        let mut agent = Agent::new(client, "main", 256);
        let mut tools = registry(&["delegate"]);
        crate::goals::register_goals(&mut tools).unwrap();
        agent.tools = Some((
            tools,
            ToolContext {
                workspace: "/unused".into(),
                confirmation: None,
                cancellation: Cancellation::default(),
            },
        ));
        agent.set_crew(vec![Role {
            name: OBSERVER,
            instructions: "stan rules".into(),
            model: Some("stan-model".into()),
            api: None,
            registry: None,
            custom: None,
        }]);
        agent.send_message("go").await.unwrap();
        let status = |index: usize| -> String {
            let output: Value =
                serde_json::from_str(agent.history()[index]["output"].as_str().unwrap()).unwrap();
            output["status"].as_str().unwrap().to_owned()
        };
        // a: set; b: refused; c: NOT DONE; d: refused; e: CONFIRMED; f: done; g: reworded.
        let statuses: Vec<String> = [2, 4, 6, 8, 10, 12, 14].map(status).into();
        assert_eq!(
            statuses,
            [
                "success", "rejected", "success", "rejected", "success", "success", "rejected"
            ]
        );
        assert_eq!(agent.goals()[0].status, crate::goals::Status::Done);
        assert_eq!(agent.goals()[0].goal, "Ship it");
    }

    /// #146: a steering message sent while a round runs joins the history
    /// after that round's results, and the turn goes on; one the turn never
    /// reaches a boundary for stays queued.
    #[tokio::test]
    async fn steering_joins_after_the_round_that_was_running() {
        let client = Scripted(
            |request: &Request| {
                reply(match request.input.len() {
                    1 => json!([call("a", "fake", json!({}))]),
                    _ => text("going left"),
                })
            },
            RefCell::new(Vec::new()),
        );
        let mut agent = Agent::new(client, "main", 256);
        let steering = agent.steering();
        let mut tools = ToolRegistry::default();
        tools
            .register("fake", "fake", move |_: Empty, _| {
                steering.lock().unwrap().push_back("go left".into());
                async {
                    ToolOutcome::Success {
                        output: Value::Null,
                    }
                }
            })
            .unwrap();
        agent.tools = Some((
            tools,
            ToolContext {
                workspace: "/unused".into(),
                confirmation: None,
                cancellation: Cancellation::default(),
            },
        ));
        let mut steered = Vec::new();
        agent
            .send_message_with_events("go", Cancellation::default(), &mut |event| {
                if let AgentEvent::Steered(text) = event {
                    steered.push(text.to_owned());
                }
            })
            .await
            .unwrap();
        assert_eq!(steered, ["go left"]);
        assert_eq!(agent.history()[2]["type"], "function_call_output");
        assert_eq!(agent.history()[3], user_message("go left"));
        assert_eq!(
            output_text(&agent.history()[4..]).collect::<String>(),
            "going left"
        );
        // No round to follow: it waits for the terminal to send it next.
        agent.steering().lock().unwrap().push_back("later".into());
        agent.send_message("hi").await.unwrap();
        assert_eq!(agent.steering().lock().unwrap().len(), 1);
    }

    /// Records each approval prompt, with whose it is, and gives one answer.
    struct Asks(std::sync::Mutex<Vec<(Option<String>, String)>>, Approval);
    impl Confirmation for Asks {
        fn confirm(&self, action: String) -> crate::tools::ToolFuture<Approval> {
            self.0.lock().unwrap().push((None, action));
            let answer = self.1;
            Box::pin(async move { answer })
        }
        fn confirm_for(&self, agent: &str, action: String) -> crate::tools::ToolFuture<Approval> {
            self.0.lock().unwrap().push((Some(agent.into()), action));
            let answer = self.1;
            Box::pin(async move { answer })
        }
    }

    /// #141: the third identical call in a row asks first; a denial reaches
    /// the model as a result and the turn goes on. Other arguments don't ask.
    /// In a crew run the prompt names the run.
    #[tokio::test]
    async fn the_same_call_three_times_in_a_row_asks_first() {
        for (answer, crew) in [(Approval::Denied, false), (Approval::Approved, true)] {
            let client = Scripted(
                move |request: &Request| {
                    let len = request.input.len();
                    reply(match (request.model.as_str(), len) {
                        ("main", 1) if crew => json!([call(
                            "a",
                            "delegate",
                            json!({"agent":"socks", "goal":"g", "context":"c", "done":"d", "report":"r"})
                        )]),
                        ("main", 1 | 3 | 5) | ("socks-model", 1 | 3 | 5) => {
                            json!([call(&format!("c{len}"), "fake", json!({}))])
                        }
                        ("main", 7) if !crew => json!([call("c7", "fake", json!({"x": 1}))]),
                        _ => text("done"),
                    })
                },
                RefCell::new(Vec::new()),
            );
            let asks = Arc::new(Asks(Default::default(), answer));
            let mut agent = Agent::new(client, "main", 256);
            agent.tools = Some((
                registry(&["delegate", "fake"]),
                ToolContext {
                    workspace: "/unused".into(),
                    confirmation: Some(asks.clone()),
                    cancellation: Cancellation::default(),
                },
            ));
            agent.set_crew(vec![Role {
                name: "socks",
                instructions: "socks rules".into(),
                model: Some("socks-model".into()),
                api: None,
                registry: Some(registry(&["fake"])),
                custom: None,
            }]);
            agent.send_message("go").await.unwrap();
            let whose = crew.then(|| "socks#1".to_owned());
            assert_eq!(
                *asks.0.lock().unwrap(),
                [(whose, "repeat (3 times in a row):\nfake {}".to_owned())]
            );
            if !crew {
                let third: Value =
                    serde_json::from_str(agent.history()[6]["output"].as_str().unwrap()).unwrap();
                assert_eq!(third["status"], "rejected", "{third}");
                assert!(
                    third["reason"]
                        .as_str()
                        .unwrap()
                        .contains("3 times in a row")
                );
                assert_eq!(agent.history().len(), 10, "the turn went on");
            }
        }
    }

    /// Fails `model`'s first request with a 503, then answers as `C` (#142).
    struct Flaky<C>(C, &'static str, std::cell::Cell<bool>);
    impl<C: ModelClient> Flaky<C> {
        fn first(&self, request: &Request) -> Result<(), ApiError> {
            if request.model != self.1 || self.2.replace(true) {
                return Ok(());
            }
            Err(ApiError::Http {
                status: reqwest::StatusCode::SERVICE_UNAVAILABLE,
                request_id: None,
                error_type: None,
                message: "overloaded".into(),
                retry_after: Some(std::time::Duration::ZERO),
            })
        }
    }
    impl<C: ModelClient> ModelClient for Flaky<C> {
        async fn create(&self, request: &Request) -> Result<Response, ApiError> {
            self.first(request)?;
            self.0.create(request).await
        }
        async fn create_with_tools(
            &self,
            request: &Request,
            registry: &ToolRegistry,
        ) -> Result<Response, ApiError> {
            self.first(request)?;
            self.0.create_with_tools(request, registry).await
        }
    }

    /// #142: a crew member's 503 is retried inside its run, named in the event.
    #[tokio::test]
    async fn a_crew_run_survives_a_server_error() {
        let scripted = Scripted(
            |request: &Request| {
                reply(match (request.model.as_str(), request.input.len()) {
                    ("main", 1) => json!([call(
                        "a",
                        "delegate",
                        json!({"agent":"socks", "goal":"g", "context":"c", "done":"d", "report":"r"})
                    )]),
                    ("main", _) => text("all done"),
                    _ => text("found it"),
                })
            },
            RefCell::new(Vec::new()),
        );
        let mut agent = Agent::new(
            Flaky(scripted, "socks-model", Default::default()),
            "main",
            256,
        );
        agent.tools = Some((
            registry(&["delegate"]),
            ToolContext {
                workspace: "/unused".into(),
                confirmation: None,
                cancellation: Cancellation::default(),
            },
        ));
        agent.set_crew(vec![Role {
            name: "socks",
            instructions: "socks rules".into(),
            model: Some("socks-model".into()),
            api: None,
            registry: None,
            custom: None,
        }]);
        let mut retries = Vec::new();
        let reply = agent
            .send_message_with_events("go", Cancellation::default(), &mut |event| {
                if let AgentEvent::Crew(name, AgentEvent::Retry { attempt, error, .. }) = event {
                    retries.push(format!("{name} {attempt} {error}"));
                }
            })
            .await
            .unwrap();
        assert_eq!(output_text(&reply.output).collect::<String>(), "all done");
        assert_eq!(retries.len(), 1, "{retries:?}");
        assert!(
            retries[0].starts_with("socks#1 1 model API HTTP 503"),
            "{retries:?}"
        );
        assert!(
            agent.history()[2]["output"]
                .as_str()
                .unwrap()
                .contains("found it")
        );
    }

    /// A brief with an empty field is refused; a full one runs socks on its own
    /// model, tools and history; socks cannot delegate; a crew member that
    /// never stops runs out of turns; the orchestrator gets each result.
    #[tokio::test]
    async fn delegate_runs_a_crew_member_in_its_own_context() {
        let brief = |done: &str| json!({"agent":"socks", "goal":"g", "context":"c", "done":done, "report":"r"});
        let client = Scripted(
            move |request: &Request| {
                let last = request.input.last().unwrap();
                reply(match (request.model.as_str(), request.input.len()) {
                    ("main", 1) => json!([
                        call("a", "delegate", brief(" ")),
                        call("b", "delegate", brief("d")),
                        call(
                            "c",
                            "delegate",
                            json!({"agent":"cheshire", "question":"stuck?"})
                        ),
                        call(
                            "d",
                            "delegate",
                            json!({"agent":"garfield", "artifact":"plan"})
                        ),
                    ]),
                    ("main", _) => text("all done"),
                    // socks tries to delegate, is told the tool does not exist, then reports.
                    ("cheap", 1) => json!([call("s1", "delegate", brief("d"))]),
                    ("cheap", _) => {
                        assert!(last["output"].as_str().unwrap().contains("unknown tool"));
                        text("found it")
                    }
                    // cheshire sees the conversation as text.
                    ("wise", _) => {
                        let seen = last["content"][0]["text"].as_str().unwrap();
                        assert!(
                            seen.contains("stuck?") && seen.contains("user: go"),
                            "{seen}"
                        );
                        text("try this")
                    }
                    // garfield never stops calling tools.
                    (_, n) => json!([call(&format!("g{n}"), "read_file", json!({}))]),
                })
            },
            RefCell::new(Vec::new()),
        );
        let mut agent = Agent::new(client, "main", 256);
        agent.tools = Some((
            registry(&["read_file", "delegate"]),
            ToolContext {
                workspace: "/unused".into(),
                confirmation: None,
                cancellation: Cancellation::default(),
            },
        ));
        let role = |name, model: &str, tools: Option<&[&str]>| Role {
            name,
            instructions: format!("{name} rules"),
            model: Some(model.into()),
            api: None,
            registry: tools.map(registry),
            custom: None,
        };
        agent.set_crew(vec![
            role("socks", "cheap", Some(&["read_file"])),
            role("garfield", "critic", Some(&["read_file"])),
            role("cheshire", "wise", None),
        ]);
        let mut crew_events = Vec::new();
        let done = agent
            .send_message_with_events("go", Cancellation::default(), &mut |event| {
                if let AgentEvent::Crew(name, inner) = event {
                    crew_events.push(match inner {
                        AgentEvent::Transcript(items) => {
                            format!("{name} transcript {}", items.len())
                        }
                        AgentEvent::Tool(ToolEvent::Requested(call)) => {
                            format!("{name} {}", call.name)
                        }
                        _ => return,
                    });
                }
            })
            .await
            .unwrap();
        assert_eq!(output_text(&done.output).next(), Some("all done"));
        // user, four calls, four outputs, final text: nothing of the crew's.
        assert_eq!(agent.history().len(), 10);
        let outputs: Vec<&str> = agent.history()[5..9]
            .iter()
            .map(|item| item["output"].as_str().unwrap())
            .collect();
        assert!(
            outputs[0].contains("required and were empty: done"),
            "{}",
            outputs[0]
        );
        assert!(outputs[1].contains("found it"), "{}", outputs[1]);
        assert!(outputs[2].contains("try this"), "{}", outputs[2]);
        assert!(outputs[3].contains("ran out of turns"), "{}", outputs[3]);
        let requests = agent.client.1.borrow();
        let of = |model: &str| {
            requests
                .iter()
                .filter(|(m, _)| m == model)
                .collect::<Vec<_>>()
        };
        assert!(of("cheap").iter().all(|(_, tools)| tools == &["read_file"]));
        assert!(of("wise").iter().all(|(_, tools)| tools.is_empty()));
        assert_eq!(of("critic").len(), MAX_CREW_ROUNDS);
        // All four ran at once (#116); the refused brief never got an id.
        for event in [
            "socks#1 delegate",
            "socks#1 transcript 4",
            "cheshire#1 transcript 2",
        ] {
            assert!(crew_events.contains(&event.into()), "{crew_events:?}");
        }
    }
    /// Delegations in a row to read-only crew members run at the same time
    /// (#116), numbered when one is named twice; mittens runs alone, after
    /// them, and the delegation after mittens starts once mittens is done.
    #[tokio::test]
    async fn read_only_delegations_run_at_once_and_mittens_alone() {
        /// Crew members briefed "together" wait for each other: run one at a
        /// time, none of them finishes.
        struct Gate(tokio::sync::Barrier);
        impl ModelClient for Gate {
            async fn create(&self, _: &Request) -> Result<Response, ApiError> {
                unreachable!("every role here has tools")
            }
            async fn create_with_tools(
                &self,
                request: &Request,
                _: &ToolRegistry,
            ) -> Result<Response, ApiError> {
                let brief = |agent: &str, goal: &str| json!({"agent":agent, "goal":goal, "context":"c", "done":"d", "report":"r"});
                let output = match (request.model.as_str(), request.input.len()) {
                    ("main", 1) => json!([
                        call("a", "delegate", brief("socks", "together")),
                        call(
                            "b",
                            "delegate",
                            json!({"agent":"garfield", "artifact":"together"})
                        ),
                        call("c", "delegate", brief("socks", "together")),
                        call("d", "delegate", brief("mittens", "alone")),
                        call("e", "delegate", brief("socks", "alone")),
                    ]),
                    ("main", _) => text("all done"),
                    (model, _) => {
                        if request.input[0].to_string().contains("together") {
                            self.0.wait().await;
                        }
                        text(model)
                    }
                };
                Ok(serde_json::from_value(reply(output)).unwrap())
            }
        }
        let mut agent = Agent::new(Gate(tokio::sync::Barrier::new(3)), "main", 256);
        agent.tools = Some((
            registry(&["read_file", "delegate"]),
            ToolContext {
                workspace: "/unused".into(),
                confirmation: None,
                cancellation: Cancellation::default(),
            },
        ));
        let role = |name, tools: &[&str]| Role {
            name,
            instructions: format!("{name} rules"),
            model: Some(name.into()),
            api: None,
            registry: Some(registry(tools)),
            custom: None,
        };
        agent.set_crew(vec![
            role("socks", &["read_file"]),
            role("mittens", &["read_file", "bash", "edit_file"]),
            role("garfield", &["read_file"]),
        ]);
        let mut finished = Vec::new();
        let mut events = |event: AgentEvent<'_>| {
            if let AgentEvent::Crew(label, AgentEvent::Transcript(_)) = event {
                finished.push(label.to_owned());
            }
        };
        let turn = agent.send_message_with_events("go", Cancellation::default(), &mut events);
        tokio::time::timeout(std::time::Duration::from_secs(5), turn)
            .await
            .expect("the read-only delegations ran one at a time")
            .unwrap();
        finished[..3].sort();
        assert_eq!(
            finished,
            ["garfield#1", "socks#1", "socks#2", "mittens#1", "socks#3"]
        );
        let reports: Vec<Value> = agent.history()[6..11]
            .iter()
            .map(|item| serde_json::from_str(item["output"].as_str().unwrap()).unwrap())
            .collect();
        let ids: Vec<&str> = reports
            .iter()
            .map(|report| report["output"]["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            ["socks#1", "garfield#1", "socks#2", "mittens#1", "socks#3"]
        );
    }

    /// A follow-up (#116) reaches the same crew member with its history: the
    /// id comes back with the report, someone else's or an unknown id is
    /// refused, and a new history (`/new`, `/resume`) drops them all.
    #[tokio::test]
    async fn continue_follows_up_a_crew_member_with_its_context() {
        let brief = json!({"agent":"mittens", "goal":"g", "context":"c", "done":"d", "report":"r"});
        let follow =
            |agent: &str, id: &str| json!({"agent":agent, "continue":id, "message":"fix it"});
        let client = Scripted(
            move |request: &Request| {
                let first = request.input[0]["content"][0]["text"].as_str().unwrap();
                let outputs = request
                    .input
                    .iter()
                    .filter(|item| item["type"] == "function_call_output")
                    .count();
                reply(match (request.model.as_str(), first, outputs) {
                    ("main", "go", 0) => json!([call("a", "delegate", brief.clone())]),
                    ("main", "go", 1) => json!([
                        call("b", "delegate", follow("mittens", "mittens#1")),
                        call("c", "delegate", follow("socks", "mittens#1")),
                        call("d", "delegate", follow("mittens", "mittens#9")),
                    ]),
                    ("main", "again", 0) => {
                        json!([call("e", "delegate", follow("mittens", "mittens#1"))])
                    }
                    ("main", _, _) => text("done"),
                    ("worker", _, _) if request.input.len() == 1 => text("draft"),
                    ("worker", _, _) => {
                        let seen = serde_json::to_string(&request.input).unwrap();
                        assert_eq!(request.input.len(), 3, "{seen}");
                        assert!(seen.contains("draft") && seen.contains("fix it"), "{seen}");
                        text("revised")
                    }
                    other => panic!("unexpected request {other:?}"),
                })
            },
            RefCell::new(Vec::new()),
        );
        let mut agent = Agent::new(client, "main", 256);
        agent.tools = Some((
            registry(&["read_file", "delegate"]),
            ToolContext {
                workspace: "/unused".into(),
                confirmation: None,
                cancellation: Cancellation::default(),
            },
        ));
        let role = |name, model: &str, tools: &[&str]| Role {
            name,
            instructions: format!("{name} rules"),
            model: Some(model.into()),
            api: None,
            registry: Some(registry(tools)),
            custom: None,
        };
        agent.set_crew(vec![
            role("socks", "scout", &["read_file"]),
            role("mittens", "worker", &["read_file", "bash", "edit_file"]),
        ]);
        let outputs = |agent: &Agent<_>| -> Vec<String> {
            agent
                .history()
                .iter()
                .filter_map(|item| item["output"].as_str().map(str::to_owned))
                .collect()
        };
        agent.send_message("go").await.unwrap();
        let first = outputs(&agent);
        assert!(first[0].contains(r#""id":"mittens#1""#) && first[0].contains("draft"));
        assert!(first[1].contains(r#""id":"mittens#1""#) && first[1].contains("revised"));
        assert!(first[2].contains("no socks run mittens#1"), "{}", first[2]);
        assert!(
            first[3].contains("no mittens run mittens#9"),
            "{}",
            first[3]
        );
        agent.set_history(Vec::new());
        agent.send_message("again").await.unwrap();
        assert!(outputs(&agent)[0].contains("no mittens run mittens#1"));
    }
}

#[cfg(test)]
mod compact_tests {
    use super::*;

    /// #112: the last `keep` user turns stay; an earlier summary alone is
    /// never all that is left to summarize.
    #[test]
    fn kept_turns_starts_at_the_kept_user_turns() {
        let user = |text: &str| user_message(text);
        let reply = || json!({"type": "message", "role": "assistant", "content": []});
        let call = || json!({"type": "function_call_output", "call_id": "c", "output": "x"});
        let plain = [
            user("1"),
            reply(),
            user("2"),
            call(),
            reply(),
            user("3"),
            reply(),
        ];
        assert_eq!(kept_turns(&plain, 2, "note"), 2);
        assert_eq!(kept_turns(&plain, 1, "note"), 5);
        assert_eq!(kept_turns(&plain, 0, "note"), plain.len());
        // Keeping every turn leaves nothing to summarize: summarize them all.
        assert_eq!(kept_turns(&plain, 3, "note"), plain.len());
        let summarized = [
            user("note"),
            reply(),
            user("2"),
            reply(),
            user("3"),
            reply(),
        ];
        assert_eq!(kept_turns(&summarized, 2, "note"), summarized.len());
        // The same with the goals after the note (#123).
        let mut goals = summarized.clone();
        goals[0] = user("note\n\nThe goals");
        assert_eq!(kept_turns(&goals, 2, "note"), goals.len());
        assert_eq!(kept_turns(&summarized, 1, "note"), 4);
    }
}
