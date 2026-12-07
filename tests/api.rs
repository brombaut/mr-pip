use mr_pip::api::{AnthropicClient, ApiError, Request, user_message};
use serde_json::{Value, json};
use std::net::TcpListener;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, header, method, path},
};

const KEY: &str = "offline-test-key";
const FIXTURE: &str = include_str!("fixtures/message.json");

fn request() -> Request {
    Request {
        model: "claude-test-model".into(),
        instructions: None,
        max_output_tokens: 256,
        input: vec![user_message("Weather in London?")],
        api: None,
    }
}

fn client(server: &MockServer) -> AnthropicClient {
    AnthropicClient::new(KEY, &format!("{}/v1", server.uri())).unwrap()
}

fn response() -> Value {
    serde_json::from_str(FIXTURE).unwrap()
}

async fn respond_with(template: ResponseTemplate) -> ApiError {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(template)
        .expect(1)
        .mount(&server)
        .await;
    client(&server).create(&request()).await.unwrap_err()
}

#[tokio::test]
async fn sends_headers_and_body_and_replays_all_content_without_metadata_loss() {
    let server = MockServer::start().await;
    let client = client(&server);
    let mut request = request();
    request.instructions = Some("You are a test.".into());
    let initial_body = json!({
        "model": "claude-test-model",
        "max_tokens": 256,
        "system": "You are a test.",
        "messages": [{
            "role": "user",
            "content": [{"type": "text", "text": "Weather in London?"}]
        }]
    });
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", KEY))
        .and(header("anthropic-version", "2023-06-01"))
        .and(header("content-type", "application/json"))
        .and(body_json(&initial_body))
        .respond_with(ResponseTemplate::new(200).set_body_json(response()))
        .expect(1)
        .mount(&server)
        .await;

    let reply = client.create(&request).await.unwrap();
    assert_eq!(reply.id, "msg_offline");
    assert_eq!(reply.model, request.model);
    assert_eq!(reply.status, "completed");
    assert_eq!(
        (reply.usage.input_tokens, reply.usage.output_tokens),
        (12, 34)
    );
    assert_eq!(reply.usage.extra["cache_read_input_tokens"], 7);
    assert_eq!(reply.usage.extra["future_usage"], json!({"count": 1}));
    // One assistant message item: text becomes output_text, keeping its
    // citations; thinking and unknown blocks pass through whole.
    let mut content = response()["content"].clone();
    content[0]["type"] = json!("output_text");
    assert_eq!(
        reply.output,
        [json!({"type": "message", "role": "assistant", "content": content})]
    );
    assert_eq!(
        mr_pip::api::output_text(&reply.output).collect::<Vec<_>>(),
        ["Checking the weather."]
    );
    request.input.extend(reply.output);
    let mut replay_body = initial_body;
    replay_body["messages"].as_array_mut().unwrap().push(json!({
        "role": "assistant", "content": response()["content"]
    }));
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", KEY))
        .and(header("anthropic-version", "2023-06-01"))
        .and(body_json(replay_body))
        .respond_with(ResponseTemplate::new(200).set_body_json(response()))
        .expect(1)
        .mount(&server)
        .await;
    client.create(&request).await.unwrap();
    for request in server.received_requests().await.unwrap() {
        let body: Value = request.body_json().unwrap();
        assert!(
            body.get("tools").is_none(),
            "Anthropic tools are unsupported"
        );
        assert!(body.get("tool_choice").is_none());
    }
}

#[tokio::test]
async fn sends_custom_output_budget_without_clamping() {
    let server = MockServer::start().await;
    let mut request = request();
    request.max_output_tokens = 8192;
    Mock::given(method("POST"))
        .and(wiremock::matchers::body_partial_json(
            json!({"max_tokens": 8192}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(response()))
        .expect(1)
        .mount(&server)
        .await;
    client(&server).create(&request).await.unwrap();
    let body: Value = server.received_requests().await.unwrap()[0]
        .body_json()
        .unwrap();
    assert!(body.get("system").is_none(), "no instructions, no system");
}

#[tokio::test]
async fn rejects_malformed_json() {
    let error =
        respond_with(ResponseTemplate::new(200).set_body_raw("{not json", "application/json"))
            .await;
    assert!(matches!(error, ApiError::MalformedResponse(_)), "{error:?}");
}

#[tokio::test]
async fn rejects_malformed_content_blocks() {
    let mut invalid_blocks = vec![json!({"type": "text"}), json!({"type": "text", "text": 1})];
    invalid_blocks.extend([
        json!({"text": "missing type"}),
        json!({"type": 42}),
        json!("not a block"),
    ]);
    for block in invalid_blocks {
        let mut body = response();
        body["content"] = json!([block]);
        let error = respond_with(ResponseTemplate::new(200).set_body_json(body)).await;
        assert!(
            matches!(error, ApiError::MalformedResponse(_)),
            "block {block}: {error:?}"
        );
    }
}

#[tokio::test]
async fn refuses_tool_use_and_empty_replies() {
    let mut tool_block = response();
    tool_block["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type": "tool_use", "id": "toolu_1", "name": "get_weather", "input": {}}));
    // Refused even when the server did not mark the stop reason, and vice versa.
    let mut tool_stop = response();
    tool_stop["stop_reason"] = json!("tool_use");
    let mut empty = response();
    empty["content"] = json!([]);
    for body in [tool_block, tool_stop, empty] {
        let error = respond_with(ResponseTemplate::new(200).set_body_json(&body)).await;
        assert!(
            matches!(error, ApiError::InvalidResponse(_)),
            "{body}: {error:?}"
        );
    }
}

#[tokio::test]
async fn truncated_reply_is_incomplete() {
    let server = MockServer::start().await;
    let mut body = response();
    body["stop_reason"] = json!("max_tokens");
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;
    let reply = client(&server).create(&request()).await.unwrap();
    assert_eq!(reply.status, "incomplete");
}

/// #149: calls and results in history go out as `tool_use` and `tool_result`
/// blocks, in alternating messages, with the tools declared; reasoning is left
/// out. A `tool_use` reply comes back as a `function_call` item.
#[tokio::test]
async fn tool_rounds_translate_both_ways() {
    let server = MockServer::start().await;
    let mut reply = response();
    reply["content"] = json!([
        {"type": "text", "text": "checking"},
        {"type": "tool_use", "id": "toolu_2", "name": "read_file", "input": {"path": "b"}}
    ]);
    reply["stop_reason"] = json!("tool_use");
    let tools =
        json!([{"name": "read_file", "description": "d", "input_schema": {"type": "object"}}]);
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(body_json(json!({
            "model": "claude-test-model",
            "max_tokens": 256,
            "tools": tools,
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": "Weather in London?"}]},
                {"role": "assistant", "content": [
                    {"type": "text", "text": "two reads"},
                    {"type": "tool_use", "id": "a", "name": "read_file", "input": {"path": "x"}},
                    {"type": "tool_use", "id": "b", "name": "read_file", "input": {}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "a", "content": "{\"status\":\"success\"}"},
                    {"type": "tool_result", "tool_use_id": "b", "content": "{\"status\":\"error\"}"}
                ]}
            ]
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(reply))
        .expect(1)
        .mount(&server)
        .await;
    let mut request = request();
    request.input.extend([
        json!({"type": "reasoning", "id": "rs", "summary": []}),
        json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "two reads"}]}),
        json!({"type": "function_call", "id": "fc_a", "call_id": "a", "name": "read_file", "arguments": "{\"path\":\"x\"}"}),
        json!({"type": "function_call", "id": "fc_b", "call_id": "b", "name": "read_file", "arguments": "{bad"}),
        json!({"type": "function_call_output", "call_id": "a", "output": "{\"status\":\"success\"}"}),
        json!({"type": "function_call_output", "call_id": "b", "output": "{\"status\":\"error\"}"}),
    ]);
    let reply = client(&server)
        .create_with_tools(&request, tools.as_array().unwrap())
        .await
        .unwrap();
    assert_eq!(reply.status, "completed");
    assert_eq!(reply.output[0]["content"][0]["text"], "checking");
    assert_eq!(
        reply.output[1],
        json!({"type": "function_call", "id": "fc_toolu_2", "call_id": "toolu_2",
            "name": "read_file", "arguments": "{\"path\":\"b\"}"})
    );
}

#[tokio::test]
async fn rejects_wrong_response_role_or_message_type() {
    for (field, value) in [("role", "user"), ("type", "not_message")] {
        let mut body = response();
        body[field] = json!(value);
        let error = respond_with(ResponseTemplate::new(200).set_body_json(body)).await;
        assert!(
            matches!(
                error,
                ApiError::InvalidResponse("expected an assistant message")
            ),
            "{error:?}"
        );
    }
}

#[tokio::test]
async fn preserves_json_api_error_details_without_retrying() {
    for (status, kind) in [
        (401, "authentication_error"),
        (429, "rate_limit_error"),
        (500, "api_error"),
    ] {
        let error = respond_with(
            ResponseTemplate::new(status)
                .insert_header("request-id", "req_offline")
                .set_body_json(
                    json!({"type": "error", "error": {"type": kind, "message": "test failure"}}),
                ),
        )
        .await;
        match &error {
            ApiError::Http {
                status: actual,
                request_id,
                error_type,
                message,
                ..
            } => {
                assert_eq!(actual.as_u16(), status);
                assert_eq!(request_id.as_deref(), Some("req_offline"));
                assert_eq!(error_type.as_deref(), Some(kind));
                assert_eq!(message, "test failure");
            }
            other => panic!("expected HTTP error, got {other:?}"),
        }
        let display = error.to_string();
        for detail in [
            status.to_string(),
            "req_offline".into(),
            kind.into(),
            "test failure".into(),
        ] {
            assert!(display.contains(&detail), "missing {detail}: {display}");
        }
        assert!(!display.contains(KEY));
    }
}

#[tokio::test]
async fn non_json_failure_reports_status_without_echoing_raw_body() {
    let error = respond_with(
        ResponseTemplate::new(502)
            .set_body_raw("<html>sensitive upstream diagnostic</html>", "text/html"),
    )
    .await;
    match &error {
        ApiError::Http {
            status,
            request_id,
            error_type,
            message,
            ..
        } => {
            assert_eq!(status.as_u16(), 502);
            assert_eq!(request_id, &None);
            assert_eq!(error_type, &None);
            assert_eq!(message, "server returned a non-API error response");
        }
        other => panic!("expected HTTP error, got {other:?}"),
    }
    assert!(!error.to_string().contains("sensitive upstream diagnostic"));
}

#[tokio::test]
async fn redirects_are_not_followed_or_sent_credentials() {
    let target = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&target)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&target)
        .await;
    for status in [301, 302, 303, 307, 308] {
        let error = respond_with(
            ResponseTemplate::new(status)
                .insert_header("location", format!("{}/redirected", target.uri())),
        )
        .await;
        assert!(
            matches!(error, ApiError::Http { status: actual, .. } if actual.as_u16() == status),
            "{error:?}"
        );
    }
    assert!(target.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn connection_failure_is_a_transport_error() {
    // Reserve a loopback port, then close it so connecting gets refused immediately.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let client = AnthropicClient::new(KEY, &format!("http://{address}/v1")).unwrap();
    let error = client.create(&request()).await.unwrap_err();
    assert!(
        matches!(&error, ApiError::Transport(source) if source.is_connect()),
        "{error:?}"
    );
}
