//! Native transport for any OpenAI Responses-compatible server. Replies are
//! requested as a stream (#62) so text can be shown as it arrives; the reply
//! itself is still the complete response the stream ends with.
//! History is already Responses items (`api::Item`), so a request sends them
//! as they are, after checking them; reasoning IDs and encrypted signatures
//! survive replay because the items are kept whole. Encrypted reasoning only
//! goes back to the model that wrote it (#90): providers reject another's.
use crate::{
    agent::{Delta, ModelClient},
    api::{ApiError, Endpoint, Item, Request, Response, Usage, require_key},
    tools::{ToolCall, ToolDefinition, ToolRegistry, ToolResult},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};

/// Native Responses declarations, not Anthropic tool objects or Chat Completions
/// wrappers. Only a registry-enabled Agent attaches them. Non-strict preserves
/// ordinary optional serde fields; typed dispatch validates arguments locally.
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

pub struct ResponsesClient {
    endpoint: Endpoint,
    web_search: bool,
}

impl ResponsesClient {
    /// `base_url` is a trusted API root, for example `http://127.0.0.1:8787/v1`.
    pub fn new(api_key: &str, base_url: &str) -> Result<Self, ApiError> {
        require_key(api_key)?;
        let auth = ("authorization", format!("Bearer {api_key}"));
        let endpoint = Endpoint::new(base_url, "responses", auth, Default::default())?;
        Ok(Self {
            endpoint,
            web_search: false,
        })
    }

    /// Also declare the provider's hosted `web_search` tool in tool rounds
    /// (#54). The provider runs the search; we only see `web_search_call` items.
    pub fn with_web_search(mut self, on: bool) -> Self {
        self.web_search = on;
        self
    }

    /// Exactly one HTTP request: no retries or server-side history.
    pub async fn create(&self, request: &Request) -> Result<Response, ApiError> {
        self.post(request, &[], &mut |_| {}).await
    }

    /// `delta` gets the reply's text as it arrives (#62), and of the rest only
    /// how much there is (#120). Everything else, tool calls included, is read only from the event that completes the
    /// response, so a call is never seen in pieces. A server that ignores
    /// `stream` and answers with plain JSON works as before, without deltas.
    async fn post(
        &self,
        request: &Request,
        tools: &[Value],
        delta: &mut dyn FnMut(Delta<'_>),
    ) -> Result<Response, ApiError> {
        let mut response = self.endpoint.send(&request_body(request, tools)?).await?;
        let streamed = response
            .headers()
            .get("content-type")
            .is_some_and(|kind| kind.as_bytes().starts_with(b"text/event-stream"));
        if !streamed {
            let body = response.bytes().await.map_err(ApiError::Transport)?;
            let wire = serde_json::from_slice(&body).map_err(ApiError::MalformedResponse)?;
            return translate_response(wire, !tools.is_empty(), &request.model);
        }
        // ponytail: only the first text part is streamed; a reply with several
        // shows the rest when it completes. Stream each if models send many.
        let (mut buffer, mut first) = (Vec::new(), None);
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
                match event["type"].as_str() {
                    Some(kind) if kind.ends_with(".delta") => {
                        let shown = kind == "response.output_text.delta" && {
                            let part =
                                (event["output_index"].take(), event["content_index"].take());
                            *first.get_or_insert_with(|| part.clone()) == part
                        };
                        let text = event["delta"].as_str().unwrap_or_default();
                        delta(match shown {
                            true => Delta::Text(text),
                            false => Delta::Unseen(text.chars().count()),
                        });
                    }
                    Some("response.completed" | "response.incomplete") => {
                        let wire = serde_json::from_value(event["response"].take())
                            .map_err(ApiError::MalformedResponse)?;
                        return translate_response(wire, !tools.is_empty(), &request.model);
                    }
                    Some("response.failed" | "error") => {
                        return Err(ApiError::InvalidResponse(
                            "Responses stream reported an error",
                        ));
                    }
                    _ => {}
                }
            }
        }
        Err(ApiError::InvalidResponse(
            "Responses stream ended before the response completed",
        ))
    }

    fn tools(&self, registry: &ToolRegistry) -> Vec<Value> {
        let mut tools = function_tool_declarations(registry.definitions());
        if self.web_search {
            tools.push(json!({"type": "web_search"}));
        }
        tools
    }
}

impl ModelClient for ResponsesClient {
    async fn create(&self, request: &Request) -> Result<Response, ApiError> {
        ResponsesClient::create(self, request).await
    }

    async fn create_with_tools(
        &self,
        request: &Request,
        registry: &ToolRegistry,
    ) -> Result<Response, ApiError> {
        self.post(request, &self.tools(registry), &mut |_| {}).await
    }

    async fn stream(
        &self,
        request: &Request,
        registry: Option<&ToolRegistry>,
        delta: &mut dyn FnMut(Delta<'_>),
    ) -> Result<Response, ApiError> {
        let tools = registry.map_or(Vec::new(), |registry| self.tools(registry));
        self.post(request, &tools, delta).await
    }

    async fn models(&self) -> Result<Vec<String>, ApiError> {
        self.endpoint.models().await
    }
}

fn request_body(request: &Request, tools: &[Value]) -> Result<Value, ApiError> {
    if request.model.trim().is_empty() || request.max_output_tokens == 0 || request.input.is_empty()
    {
        return Err(ApiError::Configuration(
            "Responses requests need a model, positive token limit, and input",
        ));
    }
    for item in &request.input {
        validate_input(item, !tools.is_empty())?;
    }
    validate_rounds(&request.input)?;
    let input = own_reasoning(&request.input, &request.model);
    let mut body = json!({
        "model": request.model,
        "max_output_tokens": request.max_output_tokens,
        "store": false,
        "stream": true,
        "include": ["reasoning.encrypted_content"],
        "input": input,
    });
    if let Some(instructions) = &request.instructions {
        body["instructions"] = json!(instructions);
    }
    if !tools.is_empty() {
        body["tools"] = json!(tools);
    }
    Ok(body)
}

/// Each `reasoning` item is tagged with the model that wrote it, so it stays
/// with its owner in history and through `--resume`, but never goes on the wire.
const OWNER: &str = "mrpip_model";

/// History minus other models' reasoning (#90), untagged. Untagged reasoning
/// (a log from before #90) is dropped too: losing it beats a rejected request.
/// Paired function calls stay; providers accept them without it.
fn own_reasoning(input: &[Item], model: &str) -> Vec<Value> {
    input
        .iter()
        .filter(|item| item["type"] != "reasoning" || item[OWNER] == model)
        .map(|item| {
            let mut item = item.clone();
            if let Some(item) = item.as_object_mut() {
                item.remove(OWNER);
            }
            item
        })
        .collect()
}

/// One history item about to be sent: our own user text, a tool output, or an
/// output item the server returned earlier.
fn validate_input(item: &Item, tools_enabled: bool) -> Result<(), ApiError> {
    match (item["type"].as_str(), item["role"].as_str()) {
        (Some("message"), Some("user")) => {
            let text = item["content"].as_array().is_some_and(|parts| {
                !parts.is_empty()
                    && parts.iter().all(|part| {
                        part["type"] == "input_text"
                            && part["text"].is_string()
                            && part.as_object().is_some_and(|part| part.len() == 2)
                    })
            });
            if !text {
                return Err(ApiError::InvalidResponse(
                    "user messages must hold only input_text",
                ));
            }
        }
        (Some("function_call_output"), _) => {
            if !tools_enabled
                || item["output"].as_str().is_none()
                || item["call_id"]
                    .as_str()
                    .is_none_or(|id| id.trim().is_empty())
            {
                return Err(ApiError::InvalidResponse("invalid native tool output"));
            }
        }
        _ => {
            validate_item(item, tools_enabled)?;
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct Wire {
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

/// `model` is the one requested: the reply may name a dated variant of it.
fn translate_response(
    mut response: Wire,
    tools_enabled: bool,
    model: &str,
) -> Result<Response, ApiError> {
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
    let status = match response.status.as_str() {
        "completed" if response.incomplete_details.is_none() => "completed",
        "incomplete"
            if response
                .incomplete_details
                .as_ref()
                .map(|details| details.reason.as_str())
                == Some("max_output_tokens") =>
        {
            "incomplete"
        }
        _ => {
            return Err(ApiError::InvalidResponse(
                "unsupported Responses completion status",
            ));
        }
    };
    let mut has_text = false;
    let mut call_ids = HashSet::new();
    for item in &response.output {
        if item["type"] == "function_call" {
            if status == "incomplete" {
                return Err(ApiError::InvalidResponse(
                    "the model hit the output limit (max_tokens) while writing a tool call; send the message again",
                ));
            }
            let call = function_call(item)?;
            if !tools_enabled || status != "completed" || !call_ids.insert(call.call_id) {
                return Err(ApiError::InvalidResponse(
                    "disabled, incomplete, or duplicate tool call",
                ));
            }
        }
        has_text |= validate_item(item, tools_enabled)?;
    }
    if !has_text && call_ids.is_empty() {
        return Err(ApiError::InvalidResponse(
            "Responses result has no text output",
        ));
    }
    for item in &mut response.output {
        if item["type"] == "reasoning" {
            item[OWNER] = json!(model);
        }
    }
    Ok(Response {
        id: response.id,
        model: response.model,
        status: status.into(),
        output: response.output,
        usage: response.usage,
    })
}

// Validate known fields, while preserving the original JSON (including new
// metadata fields) for replay. Unknown item/content kinds must not disappear.
// True when the item carries nonempty text.
fn validate_item(item: &Value, tools_enabled: bool) -> Result<bool, ApiError> {
    let kind = item["type"].as_str().ok_or(ApiError::InvalidResponse(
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
            let mut has_text = false;
            for block in message.content {
                let text = match block["type"].as_str() {
                    Some("output_text") => {
                        serde_json::from_value::<OutputText>(block)
                            .map_err(ApiError::MalformedResponse)?
                            .text
                    }
                    Some("refusal") => {
                        serde_json::from_value::<Refusal>(block)
                            .map_err(ApiError::MalformedResponse)?
                            .refusal
                    }
                    _ => {
                        return Err(ApiError::InvalidResponse(
                            "unsupported Responses message content",
                        ));
                    }
                };
                has_text |= !text.is_empty();
            }
            Ok(has_text)
        }
        "function_call" if tools_enabled => {
            function_call(item)?;
            Ok(false)
        }
        // A search the provider already ran (#54); kept whole for replay.
        "web_search_call" if tools_enabled => {
            if item["id"].as_str().is_none_or(|id| id.trim().is_empty()) {
                return Err(ApiError::InvalidResponse("web search call has no ID"));
            }
            Ok(false)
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
            Ok(false)
        }
        _ => Err(ApiError::InvalidResponse(
            "tool calls and other Responses output items are not supported in text-only chat",
        )),
    }
}

/// The `function_call` items, in order.
pub(crate) fn tool_calls(items: &[Item]) -> Result<Vec<ToolCall>, ApiError> {
    items
        .iter()
        .filter(|item| item["type"] == "function_call")
        .map(function_call)
        .collect()
}

/// One `function_call_output` item per result.
pub(crate) fn tool_outputs(results: Vec<ToolResult>) -> Vec<Item> {
    results
        .into_iter()
        .map(|result| {
            json!({"type":"function_call_output", "call_id":result.call_id,
                "output":serde_json::to_string(&result.outcome).expect("tool outcome is JSON")})
        })
        .collect()
}

fn function_call(item: &Value) -> Result<ToolCall, ApiError> {
    let string = |key| {
        item[key]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or(ApiError::InvalidResponse(
                "function call needs nonblank string IDs and name",
            ))
    };
    string("id")?;
    let call_id = string("call_id")?.to_owned();
    let name = string("name")?.to_owned();
    let arguments = item["arguments"]
        .as_str()
        .ok_or(ApiError::InvalidResponse(
            "function arguments must be a string",
        ))?
        .to_owned();
    if item.get("status").is_some_and(|s| s != "completed") {
        return Err(ApiError::InvalidResponse("function call is not completed"));
    }
    // Invalid JSON is a recoverable tool outcome, not a lost call ID.
    Ok(ToolCall {
        call_id,
        name,
        arguments,
    })
}

// Reject invalid history BEFORE HTTP, including missing, reordered, duplicate,
// unsolicited outputs and reused call IDs. No provider retries are performed.
fn validate_rounds(input: &[Value]) -> Result<(), ApiError> {
    let mut seen = HashSet::new();
    let mut pending = VecDeque::new();
    let mut results_started = false;
    for item in input {
        match item["type"].as_str() {
            Some("function_call") => {
                let call = function_call(item)?;
                if results_started || !seen.insert(call.call_id.clone()) {
                    return Err(ApiError::InvalidResponse(
                        "duplicate or misplaced function call",
                    ));
                }
                pending.push_back(call.call_id);
            }
            Some("function_call_output") => {
                if pending.pop_front().as_deref() != item["call_id"].as_str() {
                    return Err(ApiError::InvalidResponse(
                        "unmatched or reordered function output",
                    ));
                }
                results_started = !pending.is_empty();
            }
            _ if !pending.is_empty() && (item["role"] == "user" || results_started) => {
                return Err(ApiError::InvalidResponse("unanswered function call"));
            }
            _ => {}
        }
    }
    if !pending.is_empty() {
        return Err(ApiError::InvalidResponse("unanswered function call"));
    }
    Ok(())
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

#[cfg(test)]
mod protocol_tests {
    use super::*;
    use crate::api::user_message;

    fn call(id: &str) -> Value {
        json!({"type":"function_call", "id":format!("fc_{id}"), "call_id":id,
            "name":"fake", "arguments":"{malformed", "status":"completed", "future":true})
    }
    fn envelope(output: Value) -> Wire {
        serde_json::from_value(json!({"id":"r", "object":"response", "model":"m",
            "status":"completed", "output":output,
            "usage":{"input_tokens":1,"output_tokens":2}}))
        .unwrap()
    }
    fn output(id: &str) -> Value {
        json!({"type":"function_call_output", "call_id":id,
            "output":"{\"status\":\"error\",\"message\":\"invalid arguments\"}"})
    }

    #[test]
    fn gated_native_multi_call_round_preserves_order_reasoning_and_errors() {
        let items = json!([
            {"type":"reasoning", "id":"rs", "summary":[], "encrypted_content":"opaque", "future":42},
            call("a"), call("b")
        ]);
        assert!(translate_response(envelope(items.clone()), false, "m").is_err());
        let reply = translate_response(envelope(items.clone()), true, "m").unwrap();
        let mut request = Request {
            model: "m".into(),
            instructions: None,
            max_output_tokens: 42,
            input: vec![user_message("go")],
            api: None,
        };
        request.input.extend(reply.output);
        let declarations = vec![json!({"type":"function", "name":"fake"})];
        assert!(
            request_body(&request, &declarations).is_err(),
            "unanswered calls"
        );
        request.input.extend([output("a"), output("b")]);
        let body = request_body(&request, &declarations).unwrap();
        assert_eq!(
            &body["input"].as_array().unwrap()[1..4],
            items.as_array().unwrap()
        );
        assert_eq!(body["input"][4], output("a"));
        assert_eq!(body["input"][5], output("b"));
        assert_eq!(body["tools"], json!(declarations));
        assert!(
            request_body(&request, &[]).is_err(),
            "text mode rejects tool history"
        );
    }

    /// #90: B never gets A's reasoning, A gets it back, the tag never goes on
    /// the wire, and it survives the session log (history as JSON).
    #[test]
    fn reasoning_only_goes_back_to_the_model_that_wrote_it() {
        let reasoning =
            json!({"type":"reasoning", "id":"rs", "summary":[], "encrypted_content":"a's"});
        let reply =
            translate_response(envelope(json!([reasoning.clone(), call("a")])), true, "a").unwrap();
        let mut input = vec![user_message("go")];
        input.extend(reply.output);
        input.push(output("a"));
        let logged: Vec<Item> =
            serde_json::from_str(&serde_json::to_string(&input).unwrap()).unwrap();
        let tools = vec![json!({"type":"function", "name":"fake"})];
        let body = |model: &str| {
            let request = Request {
                model: model.into(),
                instructions: None,
                max_output_tokens: 42,
                input: logged.clone(),
                api: None,
            };
            request_body(&request, &tools).unwrap()["input"].clone()
        };
        assert_eq!(
            body("a"),
            json!([user_message("go"), reasoning, call("a"), output("a")])
        );
        assert_eq!(
            body("b"),
            json!([user_message("go"), call("a"), output("a")])
        );
        let mut untagged = logged.clone();
        untagged[1].as_object_mut().unwrap().remove(OWNER);
        assert_eq!(
            own_reasoning(&untagged, "a").len(),
            3,
            "unknown owner is dropped"
        );
    }

    #[test]
    fn rejects_bad_calls_and_truncation_but_retains_malformed_arguments() {
        for (key, value) in [
            ("id", json!("")),
            ("call_id", json!(" ")),
            ("name", json!(null)),
            ("arguments", json!({})),
            ("status", json!("in_progress")),
        ] {
            let mut item = call("a");
            item[key] = value;
            assert!(translate_response(envelope(json!([item])), true, "m").is_err());
        }
        assert!(translate_response(envelope(json!([call("a"), call("a")])), true, "m").is_err());
        let mut response = envelope(json!([call("a")]));
        response.status = "incomplete".into();
        response.incomplete_details = Some(IncompleteDetails {
            reason: "max_output_tokens".into(),
        });
        assert!(
            translate_response(response, true, "m").is_err(),
            "no dispatch of truncated calls"
        );
        assert!(translate_response(envelope(json!([call("a")])), true, "m").is_ok());
    }

    #[test]
    fn rejects_invalid_pairings_and_reused_ids() {
        for items in [
            vec![call("a")],
            vec![output("a")],
            vec![call("a"), output("b")],
            vec![call("a"), call("b"), output("b"), output("a")],
            vec![call("a"), output("a"), output("a")],
            vec![call("a"), output("a"), call("a"), output("a")],
            vec![call("a"), json!({"role":"user", "content":[]}), output("a")],
        ] {
            assert!(validate_rounds(&items).is_err(), "{items:?}");
        }
    }
}
