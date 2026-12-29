use mr_pip::{
    agent::{Agent, ModelClient},
    api::{ApiError, Item, Request, Response, user_message},
};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::VecDeque,
    future::{Future, pending},
    rc::Rc,
    task::{Context, Poll, Waker},
};

// Record the request at the client boundary, not a reconstruction from history.
// Pending is explicitly polled by the cancellation test: no timers or sockets.
enum Outcome {
    Reply(Result<Response, ApiError>),
    Pending,
}

#[derive(Clone)]
struct MockClient {
    requests: Rc<RefCell<Vec<Request>>>,
    outcomes: Rc<RefCell<VecDeque<Outcome>>>,
}

impl MockClient {
    fn new(outcomes: impl IntoIterator<Item = Outcome>) -> Self {
        Self {
            requests: Rc::new(RefCell::new(Vec::new())),
            outcomes: Rc::new(RefCell::new(outcomes.into_iter().collect())),
        }
    }
}

impl ModelClient for MockClient {
    async fn create(&self, request: &Request) -> Result<Response, ApiError> {
        self.requests.borrow_mut().push(request.clone());
        let outcome = self
            .outcomes
            .borrow_mut()
            .pop_front()
            .expect("unexpected API call (including an automatic retry)");
        match outcome {
            Outcome::Reply(result) => result,
            Outcome::Pending => pending().await,
        }
    }
}

fn response_json(text: &str) -> Value {
    json!({
        "id": "resp_test",
        "model": "response-model",
        "status": "completed",
        "output": [assistant(text)],
        "usage": {"input_tokens": 17, "output_tokens": 9}
    })
}

fn response(text: &str) -> Response {
    serde_json::from_value(response_json(text)).unwrap()
}

fn reply(text: &str) -> Outcome {
    Outcome::Reply(Ok(response(text)))
}

fn assistant(text: &str) -> Item {
    json!({"type": "message", "id": "msg_test", "role": "assistant",
        "content": [{"type": "output_text", "text": text}]})
}

#[tokio::test]
async fn multiple_turns_send_complete_ordered_history_and_preserve_request_config() {
    let client = MockClient::new([
        reply("first answer"),
        reply("second answer"),
        reply("third answer"),
    ]);
    let mut agent = Agent::new(client.clone(), "configured-model-not-response-model", 731);
    assert!(agent.history().is_empty());

    let mut expected = Vec::new();
    for (index, (user, answer)) in [
        ("  first question\n", "first answer"),
        ("second question", "second answer"),
        ("third question", "third answer"),
    ]
    .into_iter()
    .enumerate()
    {
        expected.push(user_message(user));
        let result = agent.send_message(user).await.unwrap();
        assert_eq!(result.output, response(answer).output);
        {
            let requests = client.requests.borrow();
            assert_eq!(requests.len(), index + 1);
            let request = &requests[index];
            assert_eq!(request.model, "configured-model-not-response-model");
            assert_eq!(request.max_output_tokens, 731);
            assert_eq!(request.instructions, None);
            assert_eq!(request.input, expected);
        }
        expected.push(assistant(answer));
        assert_eq!(agent.history(), expected);
    }
    assert!(client.outcomes.borrow().is_empty());
}

#[tokio::test]
async fn api_transport_and_malformed_failures_roll_back_without_retry_or_failed_turn_replay() {
    let malformed = serde_json::from_str::<Response>("{not JSON").unwrap_err();
    // Building an invalid URL produces a real reqwest error without network I/O.
    let transport = reqwest::Client::new()
        .get("http://[invalid")
        .build()
        .unwrap_err();
    let failures = [
        ApiError::Http {
            // A 400 is final (#142); 429 and 5xx are retried.
            status: reqwest::StatusCode::BAD_REQUEST,
            request_id: Some("req_failed".into()),
            error_type: Some("invalid_request_error".into()),
            message: "bad request".into(),
            retry_after: None,
        },
        ApiError::Transport(transport),
        ApiError::MalformedResponse(malformed),
    ];

    for failure in failures {
        let expected_error = failure.to_string();
        let client = MockClient::new([
            reply("existing answer"),
            Outcome::Reply(Err(failure)),
            reply("recovered answer"),
        ]);
        let mut agent = Agent::new(client.clone(), "test-model", 123);
        agent.send_message("existing question").await.unwrap();
        let before = agent.history().to_vec();

        let error = agent.send_message("failed question").await.unwrap_err();
        assert_eq!(error.to_string(), expected_error);
        assert_eq!(agent.history(), before);
        assert_eq!(client.requests.borrow().len(), 2, "failure must not retry");
        let mut failed_request = before.clone();
        failed_request.push(user_message("failed question"));
        assert_eq!(client.requests.borrow()[1].input, failed_request);

        agent.send_message("new valid question").await.unwrap();
        let mut next_request = before;
        next_request.push(user_message("new valid question"));
        let requests = client.requests.borrow();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[2].input, next_request);
        next_request.push(assistant("recovered answer"));
        assert_eq!(agent.history(), next_request);
        assert!(client.outcomes.borrow().is_empty());
    }
}

#[tokio::test]
async fn response_metadata_and_unknown_items_survive_return_history_and_replay() {
    let mut raw = response_json("answer with citations");
    raw["id"] = json!("resp_structured");
    raw["status"] = json!("incomplete");
    raw["usage"] = json!({
        "input_tokens": 42,
        "output_tokens": 11,
        "input_tokens_details": {"cached_tokens": 37},
        "future_usage": {"nested": true}
    });
    raw["output"] = json!([
        {"type": "reasoning", "id": "rs", "summary": [], "encrypted_content": "signed-value"},
        {"type": "message", "id": "msg", "role": "assistant", "content": [
            {"type": "output_text", "text": "answer with citations", "annotations": [{"source": "doc"}]}]},
        {"type": "future_item", "nested": {"items": [1, true, null]}, "signature": "opaque"}
    ]);
    let expected: Response = serde_json::from_value(raw.clone()).unwrap();
    let client = MockClient::new([Outcome::Reply(Ok(expected.clone())), reply("follow-up")]);
    let mut agent = Agent::new(client.clone(), "test-model", 500);

    let returned = agent.send_message("question").await.unwrap();
    assert_eq!(returned, expected);
    assert_eq!(
        returned.usage.extra["future_usage"],
        json!({"nested": true})
    );
    assert_eq!(json!(agent.history()[1..]), raw["output"]);

    agent.send_message("follow-up question").await.unwrap();
    let requests = client.requests.borrow();
    assert_eq!(json!(requests[1].input[1..4]), raw["output"]);
}

#[tokio::test]
async fn unknown_only_output_is_not_mistaken_for_empty_or_tool_output() {
    let mut raw = response_json("unused");
    raw["output"] = json!([{"type": "future_item", "payload": ["opaque"]}]);
    let expected: Response = serde_json::from_value(raw).unwrap();
    let client = MockClient::new([Outcome::Reply(Ok(expected.clone()))]);
    let mut agent = Agent::new(client, "test-model", 100);

    let returned = agent.send_message("question").await.unwrap();
    assert_eq!(returned.output, expected.output);
    assert_eq!(agent.history()[1..], expected.output[..]);
}

#[tokio::test]
async fn instructions_go_with_every_request_and_survive_compact() {
    use mr_pip::tools::Cancellation;
    let client = MockClient::new([reply("one"), reply("summary"), reply("two")]);
    let mut agent = Agent::new(client.clone(), "m", 64);
    agent.set_instructions("You are a test.");
    agent.send_message("first").await.unwrap();
    agent
        .compact("summarize", "note", 0, Cancellation::default(), &mut |_| {})
        .await
        .unwrap();
    agent.send_message("second").await.unwrap();
    for request in client.requests.borrow().iter() {
        assert_eq!(request.instructions.as_deref(), Some("You are a test."));
    }
    // The system prompt is never part of history.
    assert!(
        !json!(agent.history())
            .to_string()
            .contains("You are a test.")
    );
}

/// Compaction runs on the session's model, whatever `/model` last set (#134).
#[tokio::test]
async fn compact_uses_the_session_model() {
    use mr_pip::tools::Cancellation;
    let client = MockClient::new([reply("one"), reply("summary")]);
    let mut agent = Agent::new(client.clone(), "start", 64);
    agent.send_message("first").await.unwrap();
    agent.set_model("switched");
    agent
        .compact("summarize", "note", 0, Cancellation::default(), &mut |_| {})
        .await
        .unwrap();
    let models: Vec<_> = client
        .requests
        .borrow()
        .iter()
        .map(|r| r.model.clone())
        .collect();
    assert_eq!(models, ["start", "switched"]);
}

#[tokio::test]
async fn invalid_responses_leave_history_unchanged_and_are_not_replayed() {
    // A tool call in text-only chat, no output, and an unknown status.
    let mut tool_call = response_json("calling a tool");
    tool_call["output"].as_array_mut().unwrap().push(json!(
        {"type": "function_call", "id": "fc", "call_id": "c", "name": "unexpected", "arguments": "{}"}
    ));
    let mut empty = response_json("unused");
    empty["output"] = json!([]);
    let mut failed = response_json("failed");
    failed["status"] = json!("failed");

    for raw in [tool_call, empty, failed] {
        let invalid: Response = serde_json::from_value(raw.clone()).unwrap();
        let client = MockClient::new([
            reply("existing answer"),
            Outcome::Reply(Ok(invalid)),
            reply("valid answer"),
        ]);
        let mut agent = Agent::new(client.clone(), "test-model", 100);
        agent.send_message("existing question").await.unwrap();
        let before = agent.history().to_vec();

        let error = agent.send_message("rejected question").await.unwrap_err();
        assert!(
            matches!(error, ApiError::InvalidResponse(_)),
            "{raw}: {error}"
        );
        assert_eq!(agent.history(), before, "{raw}");
        assert_eq!(client.requests.borrow().len(), 2);

        agent.send_message("valid question").await.unwrap();
        let mut expected = before;
        expected.push(user_message("valid question"));
        assert_eq!(client.requests.borrow()[2].input, expected, "{raw}");
        expected.push(assistant("valid answer"));
        assert_eq!(agent.history(), expected, "{raw}");
        assert_eq!(client.requests.borrow().len(), 3);
    }
}

#[tokio::test]
async fn dropping_an_in_flight_send_preserves_history_and_next_request() {
    let client = MockClient::new([
        reply("existing answer"),
        Outcome::Pending,
        reply("next answer"),
    ]);
    let mut agent = Agent::new(client.clone(), "test-model", 100);
    agent.send_message("existing question").await.unwrap();
    let before = agent.history().to_vec();

    {
        let mut in_flight = std::pin::pin!(agent.send_message("cancelled question"));
        let mut context = Context::from_waker(Waker::noop());
        assert!(matches!(
            in_flight.as_mut().poll(&mut context),
            Poll::Pending
        ));
        assert_eq!(
            client.requests.borrow().len(),
            2,
            "must reach the client before cancellation"
        );
        let mut attempted = before.clone();
        attempted.push(user_message("cancelled question"));
        assert_eq!(client.requests.borrow()[1].input, attempted);
        // Dropping this future is cancellation, without completing the response.
    }
    assert_eq!(agent.history(), before);

    agent.send_message("next question").await.unwrap();
    let mut expected = before;
    expected.push(user_message("next question"));
    assert_eq!(client.requests.borrow()[2].input, expected);
    expected.push(assistant("next answer"));
    assert_eq!(agent.history(), expected);
    assert_eq!(client.requests.borrow().len(), 3);
    assert!(client.outcomes.borrow().is_empty());
}

#[tokio::test]
async fn invalid_request_configuration_never_calls_inference() {
    for (model, tokens) in [(" ", 256), ("test", 0)] {
        let client = MockClient::new([]);
        let mut agent = Agent::new(client.clone(), model, tokens);
        assert!(matches!(
            agent.send_message("go").await,
            Err(ApiError::Configuration(_))
        ));
        assert!(client.requests.borrow().is_empty());
        assert!(agent.history().is_empty());
    }
}

#[tokio::test]
async fn blank_inputs_are_rejected_before_calling_client_or_changing_history() {
    let client = MockClient::new([reply("existing answer"), reply("next answer")]);
    let mut agent = Agent::new(client.clone(), "test-model", 100);

    // Exercise both an empty conversation and an established one.
    for established in [false, true] {
        if established {
            agent.send_message("existing question").await.unwrap();
        }
        let before = agent.history().to_vec();
        let calls_before = client.requests.borrow().len();
        for blank in ["", " ", "\t\r\n", "\u{2003}\u{00a0}"] {
            let error = agent.send_message(blank).await.unwrap_err();
            assert!(matches!(
                error,
                ApiError::InvalidInput("message must not be blank")
            ));
            assert_eq!(
                error.to_string(),
                "invalid input: message must not be blank"
            );
            assert!(std::error::Error::source(&error).is_none());
            assert_eq!(agent.history(), before);
            assert_eq!(client.requests.borrow().len(), calls_before);
        }
    }

    agent.send_message("next question").await.unwrap();
    assert_eq!(client.requests.borrow().len(), 2);
    assert_eq!(
        client.requests.borrow()[1].input,
        vec![
            user_message("existing question"),
            assistant("existing answer"),
            user_message("next question"),
        ]
    );
}

#[tokio::test]
async fn compact_replaces_history_only_with_a_complete_text_summary() {
    use mr_pip::tools::Cancellation;
    let mut truncated = response("half a summ");
    truncated.status = "incomplete".into();
    let client = MockClient::new([
        reply("one"),
        reply("two"),
        Outcome::Reply(Err(ApiError::InvalidResponse("boom"))),
        Outcome::Reply(Ok(truncated)),
        reply("   "),
        reply("the summary"),
    ]);
    let requests = client.requests.clone();
    let mut agent = Agent::new(client, "m", 64);
    let compact = |agent: &mut Agent<MockClient>, cancellation: Cancellation| {
        let mut agent = std::mem::replace(agent, Agent::new(MockClient::new([]), "x", 1));
        async move {
            let result = agent
                .compact("summarize", "note", 0, cancellation, &mut |_| {})
                .await;
            (agent, result)
        }
    };
    // Nothing to summarize yet: no request at all.
    let (a, result) = compact(&mut agent, Cancellation::default()).await;
    agent = a;
    assert!(matches!(result, Err(ApiError::InvalidInput(_))));
    agent.send_message("first").await.unwrap();
    agent.send_message("second").await.unwrap();
    let history = agent.history().to_vec();
    // An API error, a truncated summary and a blank one all leave history alone.
    for _ in 0..3 {
        let (a, result) = compact(&mut agent, Cancellation::default()).await;
        agent = a;
        assert!(result.is_err());
        assert_eq!(agent.history(), history);
    }
    // So does cancelling: the request is dropped before it reaches the client.
    let cancellation = Cancellation::default();
    cancellation.cancel();
    let (a, result) = compact(&mut agent, cancellation).await;
    agent = a;
    assert!(matches!(result, Err(ApiError::Cancelled)));
    assert_eq!(agent.history(), history);
    let (a, result) = compact(&mut agent, Cancellation::default()).await;
    agent = a;
    assert_eq!(result.unwrap().output, [assistant("the summary")]);
    assert_eq!(
        agent.history(),
        [user_message("note"), assistant("the summary")]
    );
    // The summary request carried the whole history plus the prompt.
    let last = requests.borrow().last().unwrap().input.clone();
    assert_eq!(last.len(), history.len() + 1);
    assert_eq!(last[..history.len()], history[..]);
    assert_eq!(last[history.len()], user_message("summarize"));
}

fn http(status: u16, retry_after: Option<u64>) -> ApiError {
    ApiError::Http {
        status: reqwest::StatusCode::from_u16(status).unwrap(),
        request_id: None,
        error_type: None,
        message: "busy".into(),
        retry_after: retry_after.map(std::time::Duration::from_secs),
    }
}

/// #142: a 429 is sent again after the wait the server asked for, and logged
/// as a retry; the history holds the one answered turn.
#[tokio::test]
async fn a_rate_limited_request_is_retried_after_retry_after() {
    use mr_pip::agent::AgentEvent;
    use mr_pip::tools::Cancellation;
    let client = MockClient::new([
        Outcome::Reply(Err(http(429, Some(0)))),
        Outcome::Reply(Err(http(502, Some(0)))),
        reply("answer"),
    ]);
    let mut agent = Agent::new(client.clone(), "test-model", 123);
    let mut retries = Vec::new();
    agent
        .send_message_with_events("question", Cancellation::default(), &mut |event| {
            if let AgentEvent::Retry { attempt, wait, .. } = event {
                retries.push((attempt, wait.as_secs()));
            }
        })
        .await
        .unwrap();
    assert_eq!(retries, [(1, 0), (2, 0)]);
    assert_eq!(client.requests.borrow().len(), 3);
    assert_eq!(
        agent.history(),
        [user_message("question"), assistant("answer")]
    );
}

/// #142: Esc during the wait ends the turn at once, with nothing sent again.
#[tokio::test]
async fn cancelling_during_a_retry_wait_stops_at_once() {
    use mr_pip::agent::AgentEvent;
    use mr_pip::tools::Cancellation;
    let client = MockClient::new([Outcome::Reply(Err(http(429, Some(60))))]);
    let mut agent = Agent::new(client.clone(), "test-model", 123);
    let cancellation = Cancellation::default();
    let cancel = cancellation.clone();
    let started = std::time::Instant::now();
    let error = agent
        .send_message_with_events("question", cancellation, &mut |event| {
            if let AgentEvent::Retry { .. } = event {
                cancel.cancel();
            }
        })
        .await
        .unwrap_err();
    assert!(matches!(error, ApiError::Cancelled), "{error}");
    assert!(started.elapsed().as_secs() < 5);
    assert_eq!(client.requests.borrow().len(), 1);
    assert!(agent.history().is_empty());
}
