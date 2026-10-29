use hey_ben::api::{AnthropicClient, ApiError, ContentBlock, Message, MessagesRequest, Role};
use serde_json::{Value, json};
use std::net::TcpListener;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, header, method, path},
};

const KEY: &str = "offline-test-key";
const FIXTURE: &str = include_str!("fixtures/message.json");

fn request() -> MessagesRequest {
    MessagesRequest {
        model: "claude-test-model".into(),
        max_tokens: 256,
        messages: vec![Message::user("Weather in London?")],
    }
}

fn client(server: &MockServer) -> AnthropicClient {
    AnthropicClient::with_endpoint(KEY, &format!("{}/v1/messages", server.uri())).unwrap()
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
    client(&server)
        .create_message(&request())
        .await
        .unwrap_err()
}

#[tokio::test]
async fn sends_headers_and_body_and_replays_all_content_without_metadata_loss() {
    let server = MockServer::start().await;
    let client = client(&server);
    let mut request = request();
    let initial_body = json!({
        "model": "claude-test-model",
        "max_tokens": 256,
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

    let reply = client.create_message(&request).await.unwrap();
    assert_eq!(reply.id, "msg_offline");
    assert_eq!(reply.message_type, "message");
    assert_eq!(reply.role, Role::Assistant);
    assert_eq!(reply.model, request.model);
    assert_eq!(reply.stop_reason.as_deref(), Some("tool_use"));
    assert_eq!(
        (reply.usage.input_tokens, reply.usage.output_tokens),
        (12, 34)
    );
    assert_eq!(reply.usage.extra["cache_read_input_tokens"], 7);
    assert_eq!(reply.usage.extra["future_usage"], json!({"count": 1}));
    let ContentBlock::Text(text) = &reply.content[0] else {
        panic!("expected typed text")
    };
    assert_eq!(text.text, "Checking the weather.");
    let ContentBlock::ToolUse(tool) = &reply.content[1] else {
        panic!("expected typed tool use")
    };
    assert_eq!(tool.id, "toolu_weather");
    assert_eq!(tool.name, "get_weather");
    assert_eq!(
        tool.input,
        response()["content"][1]["input"]
            .as_object()
            .unwrap()
            .clone()
    );
    assert!(matches!(&reply.content[2], ContentBlock::Other(_)));
    assert!(matches!(&reply.content[3], ContentBlock::Other(_)));

    let message = reply.into_message();
    assert_eq!(
        serde_json::to_value(&message).unwrap(),
        json!({
            "role": "assistant", "content": response()["content"]
        })
    );
    request.messages.push(message);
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
    client.create_message(&request).await.unwrap();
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
    request.max_tokens = 8192;
    Mock::given(method("POST"))
        .and(wiremock::matchers::body_partial_json(
            json!({"max_tokens": 8192}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(response()))
        .expect(1)
        .mount(&server)
        .await;
    client(&server).create_message(&request).await.unwrap();
}

#[tokio::test]
async fn rejects_malformed_json() {
    let error =
        respond_with(ResponseTemplate::new(200).set_body_raw("{not json", "application/json"))
            .await;
    assert!(matches!(error, ApiError::MalformedResponse(_)), "{error:?}");
}

#[tokio::test]
async fn rejects_missing_known_fields_and_invalid_tool_inputs() {
    let mut invalid_blocks = vec![json!({"type": "text"})];
    for field in ["id", "name", "input"] {
        let mut block = response()["content"][1].clone();
        block.as_object_mut().unwrap().remove(field);
        invalid_blocks.push(block);
    }
    for input in [Value::Null, json!([]), json!("not an object"), json!(42)] {
        invalid_blocks.push(json!({
            "type": "tool_use", "id": "toolu_test", "name": "test", "input": input
        }));
    }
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
    let client =
        AnthropicClient::with_endpoint(KEY, &format!("http://{address}/v1/messages")).unwrap();
    let error = client.create_message(&request()).await.unwrap_err();
    assert!(
        matches!(&error, ApiError::Transport(source) if source.is_connect()),
        "{error:?}"
    );
}
