use mr_pip::{
    agent::{Agent, MessagesClient},
    api::{ApiError, ContentBlock, Message, MessagesRequest, MessagesResponse, Role},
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
    Reply(Result<MessagesResponse, ApiError>),
    Pending,
}

#[derive(Clone)]
struct MockClient {
    requests: Rc<RefCell<Vec<MessagesRequest>>>,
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

impl MessagesClient for MockClient {
    async fn create_message(
        &self,
        request: &MessagesRequest,
    ) -> Result<MessagesResponse, ApiError> {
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
        "id": "msg_test",
        "type": "message",
        "role": "assistant",
        "content": [{"type": "text", "text": text}],
        "model": "response-model",
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 17, "output_tokens": 9}
    })
}

fn response(text: &str) -> MessagesResponse {
    serde_json::from_value(response_json(text)).unwrap()
}

fn reply(text: &str) -> Outcome {
    Outcome::Reply(Ok(response(text)))
}

fn assistant(text: &str) -> Message {
    response(text).into_message()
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
        expected.push(Message::user(user));
        let result = agent.send_message(user).await.unwrap();
        assert_eq!(result.content, response(answer).content);
        {
            let requests = client.requests.borrow();
            assert_eq!(requests.len(), index + 1);
            let request = &requests[index];
            assert_eq!(request.model, "configured-model-not-response-model");
            assert_eq!(request.max_tokens, 731);
            assert_eq!(request.messages, expected);
        }
        expected.push(assistant(answer));
        assert_eq!(agent.history(), expected);
    }
    assert!(client.outcomes.borrow().is_empty());
}

#[tokio::test]
async fn api_transport_and_malformed_failures_roll_back_without_retry_or_failed_turn_replay() {
    let malformed = serde_json::from_str::<MessagesResponse>("{not JSON").unwrap_err();
    // Building an invalid URL produces a real reqwest error without network I/O.
    let transport = reqwest::Client::new()
        .get("http://[invalid")
        .build()
        .unwrap_err();
    let failures = [
        ApiError::Http {
            status: reqwest::StatusCode::TOO_MANY_REQUESTS,
            request_id: Some("req_failed".into()),
            error_type: Some("rate_limit_error".into()),
            message: "try later".into(),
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
        failed_request.push(Message::user("failed question"));
        assert_eq!(client.requests.borrow()[1].messages, failed_request);

        agent.send_message("new valid question").await.unwrap();
        let mut next_request = before;
        next_request.push(Message::user("new valid question"));
        let requests = client.requests.borrow();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[2].messages, next_request);
        next_request.push(assistant("recovered answer"));
        assert_eq!(agent.history(), next_request);
        assert!(client.outcomes.borrow().is_empty());
    }
}

#[tokio::test]
async fn response_metadata_and_unknown_blocks_survive_return_history_and_replay() {
    let mut raw = response_json("answer with citations");
    raw["id"] = json!("msg_structured");
    raw["stop_reason"] = json!("max_tokens");
    raw["usage"] = json!({
        "input_tokens": 42,
        "output_tokens": 11,
        "cache_read_input_tokens": 37,
        "future_usage": {"nested": true}
    });
    raw["content"] = json!([
        {"type": "thinking", "thinking": "reasoning", "signature": "signed-value"},
        {"type": "text", "text": "answer with citations", "citations": [{"source": "doc"}]},
        {"type": "future_block", "nested": {"items": [1, true, null]}, "signature": "opaque"}
    ]);
    let expected: MessagesResponse = serde_json::from_value(raw.clone()).unwrap();
    let client = MockClient::new([Outcome::Reply(Ok(expected.clone())), reply("follow-up")]);
    let mut agent = Agent::new(client.clone(), "test-model", 500);

    let returned = agent.send_message("question").await.unwrap();
    assert_eq!(returned.id, "msg_structured");
    assert_eq!(returned.message_type, "message");
    assert_eq!(returned.role, Role::Assistant);
    assert_eq!(returned.model, "response-model");
    assert_eq!(returned.stop_reason.as_deref(), Some("max_tokens"));
    assert_eq!(returned.usage.input_tokens, 42);
    assert_eq!(returned.usage.output_tokens, 11);
    assert_eq!(returned.usage.extra["cache_read_input_tokens"], json!(37));
    assert_eq!(
        returned.usage.extra["future_usage"],
        json!({"nested": true})
    );
    assert_eq!(
        serde_json::to_value(&returned.content).unwrap(),
        raw["content"]
    );
    assert_eq!(agent.history()[1], expected.clone().into_message());

    agent.send_message("follow-up question").await.unwrap();
    let requests = client.requests.borrow();
    assert_eq!(requests[1].messages[1], expected.into_message());
    assert_eq!(
        serde_json::to_value(&requests[1].messages[1].content).unwrap(),
        raw["content"]
    );
}

#[tokio::test]
async fn unknown_only_content_is_not_mistaken_for_empty_or_tool_content() {
    let mut raw = response_json("unused");
    raw["content"] = json!([{"type": "future_block", "payload": ["opaque"]}]);
    let expected: MessagesResponse = serde_json::from_value(raw).unwrap();
    assert!(matches!(expected.content[0], ContentBlock::Other(_)));
    let client = MockClient::new([Outcome::Reply(Ok(expected.clone()))]);
    let mut agent = Agent::new(client, "test-model", 100);

    let returned = agent.send_message("question").await.unwrap();
    assert_eq!(returned.content, expected.content);
    assert_eq!(agent.history()[1], expected.into_message());
}

#[tokio::test]
async fn invalid_responses_leave_history_unchanged_and_are_not_replayed() {
    let mut tool_block = response_json("unused");
    tool_block["content"] = json!([
        {"type": "text", "text": "calling a tool"},
        {"type": "tool_use", "id": "tool_1", "name": "unexpected", "input": {}}
    ]);
    // Reject a tool block even when the server did not mark the stop reason.
    let mut tool_stop = response_json("not a tool block");
    tool_stop["stop_reason"] = json!("tool_use");
    let mut empty = response_json("unused");
    empty["content"] = json!([]);
    let mut wrong_role = response_json("not an assistant");
    wrong_role["role"] = json!("user");
    let mut wrong_type = response_json("not a message");
    wrong_type["type"] = json!("unexpected");

    for raw in [tool_block, tool_stop, empty, wrong_role, wrong_type] {
        let invalid: MessagesResponse = serde_json::from_value(raw.clone()).unwrap();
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
        expected.push(Message::user("valid question"));
        assert_eq!(client.requests.borrow()[2].messages, expected, "{raw}");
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
        let mut in_flight = Box::pin(agent.send_message("cancelled question"));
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
        attempted.push(Message::user("cancelled question"));
        assert_eq!(client.requests.borrow()[1].messages, attempted);
        // Dropping this future is cancellation, without completing the response.
    }
    assert_eq!(agent.history(), before);

    agent.send_message("next question").await.unwrap();
    let mut expected = before;
    expected.push(Message::user("next question"));
    assert_eq!(client.requests.borrow()[2].messages, expected);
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
        client.requests.borrow()[1].messages,
        vec![
            Message::user("existing question"),
            assistant("existing answer"),
            Message::user("next question"),
        ]
    );
}

#[tokio::test]
async fn compact_replaces_history_only_with_a_complete_text_summary() {
    use mr_pip::tools::Cancellation;
    let mut truncated = response("half a summ");
    truncated.stop_reason = Some("max_tokens".into());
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
                .compact("summarize", "note", cancellation, &mut |_| {})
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
    assert_eq!(result.unwrap().into_message(), assistant("the summary"));
    assert_eq!(
        agent.history(),
        [Message::user("note"), assistant("the summary")]
    );
    // The summary request carried the whole history plus the prompt.
    let last = requests.borrow().last().unwrap().messages.clone();
    assert_eq!(last.len(), history.len() + 1);
    assert_eq!(last[..history.len()], history[..]);
    assert_eq!(last[history.len()], Message::user("summarize"));
}
