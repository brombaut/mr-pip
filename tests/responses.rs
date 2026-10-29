use hey_ben::{
    agent::Agent,
    api::{ApiError, ContentBlock, Message, MessagesRequest, Role, TextBlock},
    responses::ResponsesClient,
    terminal::{run_chat, spawn_input},
};
use serde_json::{Map, Value, json};
use std::net::TcpListener;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, header, method, path},
};

const KEY: &str = "offline-responses-key";

fn request() -> MessagesRequest {
    MessagesRequest {
        model: "gpt-test-model".into(),
        max_tokens: 256,
        messages: vec![Message::user("Hello")],
    }
}

fn response() -> Value {
    json!({
        "id": "resp_offline",
        "object": "response",
        "status": "completed",
        "model": "gpt-test-model",
        "output": [
            {
                "type": "reasoning", "id": "rs_offline",
                "summary": [{"type": "summary_text", "text": "A summary"}],
                "encrypted_content": "encrypted-signature-do-not-change",
                "future_metadata": {"signature": "another-signature"}
            },
            {
                "type": "message", "id": "msg_offline", "status": "completed",
                "role": "assistant", "content": [
                    {"type": "output_text", "text": "Hi there.", "annotations": [
                        {"type": "url_citation", "url": "https://example.org", "title": "Example", "start_index": 0, "end_index": 2}
                    ], "logprobs": [], "future_text_metadata": true},
                    {"type": "refusal", "refusal": "Not that request."}
                ],
                "future_message_metadata": {"value": 1}
            }
        ],
        "usage": {
            "input_tokens": 12, "output_tokens": 34, "total_tokens": 46,
            "output_tokens_details": {"reasoning_tokens": 7}
        },
        "incomplete_details": null, "error": null
    })
}

fn client(server: &MockServer) -> ResponsesClient {
    ResponsesClient::new(KEY, &format!("{}/v1", server.uri())).unwrap()
}

fn initial_body() -> Value {
    json!({
        "model": "gpt-test-model", "max_output_tokens": 256,
        "store": false, "stream": false, "include": ["reasoning.encrypted_content"],
        "input": [{"role": "user", "content": [{"type": "input_text", "text": "Hello"}]}]
    })
}

async fn respond_with(template: ResponseTemplate) -> ApiError {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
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
async fn responses_terminal_uses_neutral_labels_without_exposing_native_metadata() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .and(body_json(initial_body()))
        .respond_with(ResponseTemplate::new(200).set_body_json(response()))
        .expect(1)
        .mount(&server)
        .await;
    let mut agent = Agent::new(client(&server), "gpt-test-model", 256);
    let mut input = spawn_input(std::io::Cursor::new(b"Hello\n")).unwrap();
    let (mut output, mut errors) = (Vec::new(), Vec::new());
    run_chat(
        &mut agent,
        &mut input,
        &mut output,
        &mut errors,
        std::future::pending(),
    )
    .await
    .unwrap();
    assert_eq!(
        output,
        b"You: Assistant: Hi there.\nAssistant: Not that request.\nYou: \n"
    );
    assert!(errors.is_empty());
    assert_eq!(agent.history().len(), 2);
    assert!(agent.history()[1].content.iter().any(|block| {
        matches!(block, ContentBlock::Other(object) if object["item"]["encrypted_content"] == "encrypted-signature-do-not-change")
    }));
}

#[tokio::test]
async fn sends_native_headers_and_body_and_preserves_output_for_replay() {
    let server = MockServer::start().await;
    let client = client(&server);
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .and(header("authorization", format!("Bearer {KEY}")))
        .and(header("originator", "opencode"))
        .and(header("user-agent", "opencode/hey-ben"))
        .and(header("content-type", "application/json"))
        .and(body_json(initial_body()))
        .respond_with(ResponseTemplate::new(200).set_body_json(response()))
        .expect(1)
        .mount(&server)
        .await;
    let mut request = request();
    let reply = client.create_message(&request).await.unwrap();
    assert_eq!(reply.id, "resp_offline");
    assert_eq!(reply.message_type, "message");
    assert_eq!(reply.role, Role::Assistant);
    assert_eq!(reply.model, "gpt-test-model");
    assert_eq!(reply.stop_reason.as_deref(), Some("end_turn"));
    assert_eq!(
        (reply.usage.input_tokens, reply.usage.output_tokens),
        (12, 34)
    );
    assert_eq!(reply.usage.extra["total_tokens"], 46);
    assert_eq!(
        reply.usage.extra["output_tokens_details"]["reasoning_tokens"],
        7
    );
    let text: Vec<_> = reply
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(block) => Some(block.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, ["Hi there.", "Not that request."]);
    let native: Vec<_> = reply
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Other(block) => {
                assert_eq!(block["type"], "__hey_ben_responses_item");
                Some(block["item"].clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(json!(native), response()["output"]);

    // Serialization through the shared history model must not lose native items.
    let message =
        serde_json::from_value(serde_json::to_value(reply.into_message()).unwrap()).unwrap();
    request.messages.push(message);
    request.messages.push(Message::user("Continue"));
    let mut expected = initial_body();
    expected["input"].as_array_mut().unwrap().extend(native);
    expected["input"].as_array_mut().unwrap().push(json!({
        "role": "user", "content": [{"type": "input_text", "text": "Continue"}]
    }));
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .and(body_json(expected.clone()))
        .respond_with(ResponseTemplate::new(200).set_body_json(response()))
        .expect(1)
        .mount(&server)
        .await;
    client.create_message(&request).await.unwrap();
    let received = server.received_requests().await.unwrap();
    let body: Value = received[1].body_json().unwrap();
    assert_eq!(body, expected);
    assert_eq!(body["input"].as_array().unwrap().len(), 4);
    assert!(
        received
            .iter()
            .all(|request| !request.headers.contains_key("x-api-key"))
    );
}

#[tokio::test]
async fn retains_the_agents_own_multi_turn_loop() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(response()))
        .expect(2)
        .mount(&server)
        .await;
    let mut agent = Agent::new(client(&server), "gpt-test-model", 256);
    agent.send_message("Hello").await.unwrap();
    agent.send_message("Continue").await.unwrap();
    assert_eq!(agent.history().len(), 4);
    let requests = server.received_requests().await.unwrap();
    let body: Value = requests[1].body_json().unwrap();
    assert_eq!(body["input"][1], response()["output"][0]);
    assert_eq!(body["input"][2], response()["output"][1]);
    assert_eq!(body["input"].as_array().unwrap().len(), 4);
    assert!(body.get("previous_response_id").is_none());
    for request in requests {
        let body: Value = request.body_json().unwrap();
        assert!(
            body.get("tools").is_none(),
            "no tools before native round-trip support"
        );
        assert!(body.get("tool_choice").is_none());
    }
}

#[tokio::test]
async fn translates_plain_assistant_text_without_native_items() {
    let server = MockServer::start().await;
    let mut request = request();
    request.messages.push(Message {
        role: Role::Assistant,
        content: vec![ContentBlock::Text(TextBlock {
            text: "Earlier reply".into(),
            extra: Map::new(),
        })],
    });
    let mut expected = initial_body();
    expected["input"].as_array_mut().unwrap().push(json!({
        "role": "assistant", "content": [{"type": "output_text", "text": "Earlier reply"}]
    }));
    Mock::given(method("POST"))
        .and(body_json(expected))
        .respond_with(ResponseTemplate::new(200).set_body_json(response()))
        .expect(1)
        .mount(&server)
        .await;
    client(&server).create_message(&request).await.unwrap();
}

#[tokio::test]
async fn rejects_malformed_json_and_missing_or_mistyped_known_fields() {
    let error =
        respond_with(ResponseTemplate::new(200).set_body_raw("{bad", "application/json")).await;
    assert!(matches!(error, ApiError::MalformedResponse(_)), "{error:?}");
    let mut invalid = Vec::new();
    for field in ["id", "object", "model", "status", "output", "usage"] {
        let mut body = response();
        body.as_object_mut().unwrap().remove(field);
        invalid.push(body);
    }
    for (pointer, value) in [
        ("/id", json!(7)),
        ("/usage/input_tokens", json!("12")),
        ("/output/0/encrypted_content", json!(7)),
        ("/output/0/summary", json!({})),
        ("/output/0/summary/0/text", json!(false)),
        ("/output/1/content/0/text", Value::Null),
        ("/output/1/content/0/annotations", json!("bad")),
        ("/output/1/content/1/refusal", json!(7)),
    ] {
        let mut body = response();
        *body.pointer_mut(pointer).unwrap() = value;
        invalid.push(body);
    }
    for body in invalid {
        let error = respond_with(ResponseTemplate::new(200).set_body_json(body.clone())).await;
        assert!(
            matches!(error, ApiError::MalformedResponse(_)),
            "{body}: {error:?}"
        );
    }
}

#[tokio::test]
async fn rejects_wrong_envelopes_empty_output_and_unknown_item_or_content_kinds() {
    let mut invalid = Vec::new();
    for (pointer, value) in [
        ("/object", json!("message")),
        ("/status", json!("failed")),
        ("/status", json!("in_progress")),
        ("/id", json!("")),
        ("/output", json!([])),
        ("/output", json!([response()["output"][0].clone()])),
        ("/output/1/role", json!("user")),
        ("/output/1/status", json!("in_progress")),
        ("/output/1/content", json!([])),
        ("/output/1/content/0/type", json!("output_audio")),
        ("/output/0/summary/0/type", json!("unknown")),
        ("/error", json!({"message": "failure"})),
    ] {
        let mut body = response();
        *body.pointer_mut(pointer).unwrap() = value;
        invalid.push(body);
    }
    for kind in [
        "function_call",
        "web_search_call",
        "computer_call",
        "custom_tool_call",
        "future_item",
    ] {
        let mut body = response();
        body["output"].as_array_mut().unwrap().push(json!({
            "type": kind, "id": "call_1", "call_id": "call_1", "name": "test", "arguments": "{}"
        }));
        invalid.push(body);
    }
    for body in invalid {
        let error = respond_with(ResponseTemplate::new(200).set_body_json(body.clone())).await;
        assert!(
            matches!(error, ApiError::InvalidResponse(_)),
            "{body}: {error:?}"
        );
    }
}

#[tokio::test]
async fn accepts_only_token_limit_incomplete_responses_with_text() {
    let server = MockServer::start().await;
    let mut body = response();
    body["status"] = json!("incomplete");
    body["incomplete_details"] = json!({"reason": "max_output_tokens"});
    body["output"][1]["status"] = json!("incomplete");
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body.clone()))
        .expect(1)
        .mount(&server)
        .await;
    let reply = client(&server).create_message(&request()).await.unwrap();
    assert_eq!(reply.stop_reason.as_deref(), Some("max_tokens"));
    for details in [
        Value::Null,
        json!({"reason": "content_filter"}),
        json!({"reason": "other"}),
    ] {
        body["incomplete_details"] = details;
        let error = respond_with(ResponseTemplate::new(200).set_body_json(body.clone())).await;
        assert!(matches!(error, ApiError::InvalidResponse(_)), "{error:?}");
    }
}

#[tokio::test]
async fn maps_structured_http_errors_and_never_echoes_non_json_bodies() {
    for (status, detail, expected_type) in [
        (
            401,
            json!({"type": "authentication_error", "code": "invalid_api_key", "message": "Test failure"}),
            Some("authentication_error (invalid_api_key)"),
        ),
        (
            429,
            json!({"code": "rate_limit_exceeded", "message": "Test failure"}),
            Some("rate_limit_exceeded"),
        ),
        (
            500,
            json!({"type": "server_error", "message": "Test failure"}),
            Some("server_error"),
        ),
        (400, json!({"message": "Test failure"}), None),
    ] {
        let error = respond_with(
            ResponseTemplate::new(status)
                .insert_header("x-request-id", "req_offline")
                .set_body_json(json!({"error": detail})),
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
                assert_eq!(error_type.as_deref(), expected_type);
                assert_eq!(message, "Test failure");
            }
            other => panic!("expected HTTP error: {other:?}"),
        }
        assert!(!error.to_string().contains(KEY));
    }
    let error = respond_with(
        ResponseTemplate::new(502)
            .set_body_raw("<html>sensitive upstream diagnostic</html>", "text/html"),
    )
    .await;
    assert!(
        matches!(&error, ApiError::Http { status, error_type: None, message, .. }
        if status.as_u16() == 502 && message == "server returned a non-API error response")
    );
    assert!(!error.to_string().contains("sensitive upstream diagnostic"));
}

#[tokio::test]
async fn refuses_all_redirects_without_forwarding_credentials() {
    let target = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&target)
        .await;
    Mock::given(method("GET"))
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
            matches!(error, ApiError::Http { status: actual, .. } if actual.as_u16() == status)
        );
    }
    assert!(target.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn rejects_incompatible_history_before_making_http_requests() {
    let server = MockServer::start().await;
    let client = client(&server);
    for block in [
        json!({"type": "thinking", "thinking": "Anthropic reasoning", "signature": "sig"}),
        json!({"type": "tool_use", "id": "t", "name": "test", "input": {}}),
        json!({"type": "__hey_ben_responses_item"}),
        json!({"type": "__hey_ben_responses_item", "item": {"type": "function_call"}}),
    ] {
        let mut request = request();
        // Native items do not permit hiding a second unsupported block.
        request.messages.push(Message {
            role: Role::Assistant,
            content: vec![
                serde_json::from_value(
                    json!({"type": "__hey_ben_responses_item", "item": response()["output"][1]}),
                )
                .unwrap(),
                serde_json::from_value(block.clone()).unwrap(),
            ],
        });
        let error = client.create_message(&request).await.unwrap_err();
        assert!(
            matches!(error, ApiError::InvalidResponse(_)),
            "{block}: {error:?}"
        );
    }
    let mut request = request();
    request.messages[0].content.push(
        serde_json::from_value(json!({
            "type": "__hey_ben_responses_item", "item": response()["output"][1]
        }))
        .unwrap(),
    );
    assert!(matches!(
        client.create_message(&request).await,
        Err(ApiError::InvalidResponse(_))
    ));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[test]
fn validates_credentials_and_base_urls() {
    for key in ["", "  ", "bad\nkey", "bad\rkey"] {
        assert!(matches!(
            ResponsesClient::new(key, "http://127.0.0.1:8787/v1"),
            Err(ApiError::Configuration(_))
        ));
    }
    for base in [
        "",
        "not a URL",
        "/v1",
        "ftp://localhost/v1",
        "http://localhost/v1?secret=x",
        "http://localhost/v1#fragment",
        "http://user:password@localhost/v1",
    ] {
        assert!(
            matches!(
                ResponsesClient::new(KEY, base),
                Err(ApiError::Configuration(_))
            ),
            "{base}"
        );
    }
    for base in [
        "http://localhost:8787/v1",
        "http://localhost:8787/v1/",
        "https://example.org",
        "http://127.0.0.1:8787/",
    ] {
        assert!(ResponsesClient::new(KEY, base).is_ok(), "{base}");
    }
}

#[tokio::test]
async fn connection_failure_is_a_transport_error() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let client = ResponsesClient::new(KEY, &format!("http://{address}/v1/")).unwrap();
    let error = client.create_message(&request()).await.unwrap_err();
    assert!(
        matches!(&error, ApiError::Transport(source) if source.is_connect()),
        "{error:?}"
    );
}
