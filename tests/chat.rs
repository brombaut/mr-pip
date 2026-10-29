use hey_ben::{
    agent::Agent,
    api::AnthropicClient,
    terminal::{run_chat, spawn_input},
};
use serde_json::json;
use std::{future::pending, io::Cursor};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, header, method, path},
};

#[tokio::test]
async fn terminal_agent_and_http_client_complete_two_turns_after_a_failed_request() {
    let server = MockServer::start().await;
    let user = |text| json!({"role": "user", "content": [{"type": "text", "text": text}]});
    let assistant =
        |text| json!({"role": "assistant", "content": [{"type": "text", "text": text}]});
    let turns = [
        (
            vec![user("first")],
            200,
            json!({
                "id": "msg_first", "type": "message", "role": "assistant", "model": "chat-test",
                "content": [{"type": "text", "text": "one"}], "stop_reason": "end_turn",
                "usage": {"input_tokens": 1, "output_tokens": 1}
            }),
        ),
        (
            vec![user("first"), assistant("one"), user("failed")],
            429,
            json!({
                "type": "error", "error": {"type": "rate_limit_error", "message": "try again later"}
            }),
        ),
        (
            vec![user("first"), assistant("one"), user("second")],
            200,
            json!({
                "id": "msg_second", "type": "message", "role": "assistant", "model": "chat-test",
                "content": [{"type": "text", "text": "two"}], "stop_reason": "end_turn",
                "usage": {"input_tokens": 3, "output_tokens": 1}
            }),
        ),
    ];
    for (messages, status, response) in turns {
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .and(header("x-api-key", "offline-test-key"))
            .and(body_json(
                json!({"model": "chat-test", "max_tokens": 256, "messages": messages}),
            ))
            .respond_with(ResponseTemplate::new(status).set_body_json(response))
            .expect(1)
            .mount(&server)
            .await;
    }
    let client = AnthropicClient::with_endpoint(
        "offline-test-key",
        &format!("{}/v1/messages", server.uri()),
    )
    .unwrap();
    let mut agent = Agent::new(client, "chat-test", 256);
    let mut input = spawn_input(Cursor::new(b"\nfirst\nfailed\nsecond\n")).unwrap();
    let mut output = Vec::new();
    let mut errors = Vec::new();
    run_chat(&mut agent, &mut input, &mut output, &mut errors, pending())
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(output).unwrap(),
        "You: You: Assistant: one\nYou: You: Assistant: two\nYou: \n"
    );
    let errors = String::from_utf8(errors).unwrap();
    assert!(errors.contains("429"));
    assert!(errors.contains("try again later"));
    assert_eq!(errors.lines().count(), 1);
    assert_eq!(
        serde_json::to_value(agent.history()).unwrap(),
        json!([
            user("first"),
            assistant("one"),
            user("second"),
            assistant("two")
        ])
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
}
