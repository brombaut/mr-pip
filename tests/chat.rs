use mr_pip::{agent::Agent, api::AnthropicClient, line_editor::spawn_input, terminal::run_chat};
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
            // A 400 is final; a 429 would be retried (#142).
            400,
            json!({
                "type": "error", "error": {"type": "invalid_request_error", "message": "try again later"}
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
                json!({"model": "chat-test", "max_tokens": 256, "stream": true, "messages": messages}),
            ))
            .respond_with(ResponseTemplate::new(status).set_body_json(response))
            .expect(1)
            .mount(&server)
            .await;
    }
    let client = AnthropicClient::new("offline-test-key", &format!("{}/v1", server.uri())).unwrap();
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
    assert!(errors.contains("400"));
    assert!(errors.contains("try again later"));
    assert_eq!(errors.lines().count(), 1);
    assert_eq!(
        serde_json::to_value(agent.history()).unwrap(),
        // History is Responses items even on the Anthropic wire (#55).
        json!([
            {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "first"}]},
            {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "one"}]},
            {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "second"}]},
            {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "two"}]},
        ])
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
}

#[tokio::test]
async fn terminal_style_adds_spinner_colors_and_token_footer_without_changing_text() {
    use mr_pip::render::Style;
    use mr_pip::terminal::{ChatOptions, run_chat_with_prompts};
    use std::time::Duration;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({
                    "id": "msg", "type": "message", "role": "assistant", "model": "chat-test",
                    "content": [{"type": "text", "text": "one"}], "stop_reason": "end_turn",
                    "usage": {"input_tokens": 7, "output_tokens": 2}
                }))
                .set_delay(Duration::from_millis(350)),
        )
        .mount(&server)
        .await;
    let client = AnthropicClient::new("offline-test-key", &format!("{}/v1", server.uri())).unwrap();
    let mut agent = Agent::new(client, "chat-test", 256);
    let mut input = spawn_input(Cursor::new(b"first\n")).unwrap();
    let (_, mut prompts) = tokio::sync::mpsc::channel(1);
    let (mut output, mut errors) = (Vec::new(), Vec::new());
    let style = Style {
        verbose: false,
        tty: true,
        color: true,
    };
    run_chat_with_prompts(
        &mut agent,
        &mut input,
        &mut prompts,
        &mut output,
        &mut errors,
        pending(),
        &mut ChatOptions {
            style,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let output = String::from_utf8(output).unwrap();
    assert!(
        output.contains("\n\x1b[1;38;5;208m●\x1b[0m one\n"),
        "{output:?}"
    );
    let errors = String::from_utf8(errors).unwrap();
    // The spinner drew at least once and was erased before the footer.
    assert!(errors.contains("thinking… "), "{errors:?}");
    let footer = errors.rfind("7 in · 2 out · ").unwrap();
    assert!(
        errors[..footer].ends_with("\r\x1b[J\x1b[2m  "),
        "{errors:?}"
    );
    // The spinner had the status bar under it; the next prompt's bar has the total.
    assert!(errors.contains("esc to cancel"), "{errors:?}");
    assert!(
        output.contains("tools off\x1b[0m\n\x1b[2m  cost unknown · 7 context"),
        "{output:?}"
    );
    assert!(!errors.contains("offline-test-key"));
}

#[tokio::test]
async fn esc_mid_request_cancels_drops_the_turn_and_gives_the_message_back() {
    use mr_pip::line_editor::{Input, Key};
    use mr_pip::render::Style;
    use mr_pip::terminal::{ChatOptions, run_chat_with_prompts};
    use std::time::{Duration, Instant};
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({
                    "id": "msg", "type": "message", "role": "assistant", "model": "chat-test",
                    "content": [{"type": "text", "text": "too late"}], "stop_reason": "end_turn",
                    "usage": {"input_tokens": 1, "output_tokens": 1}
                }))
                .set_delay(Duration::from_secs(30)),
        )
        .mount(&server)
        .await;
    let client = AnthropicClient::new("offline-test-key", &format!("{}/v1", server.uri())).unwrap();
    let mut agent = Agent::new(client, "chat-test", 256);
    let (keys, mut input) = tokio::sync::mpsc::channel(16);
    for key in [Key::Char('h'), Key::Char('i'), Key::Enter] {
        keys.send(Ok(Input::Key(key))).await.unwrap();
    }
    let (_, mut prompts) = tokio::sync::mpsc::channel(1);
    let (mut output, mut errors) = (Vec::new(), Vec::new());
    let style = Style {
        verbose: false,
        tty: true,
        color: false,
    };
    let started = Instant::now();
    let mut options = ChatOptions {
        style,
        ..Default::default()
    };
    let chat = run_chat_with_prompts(
        &mut agent,
        &mut input,
        &mut prompts,
        &mut output,
        &mut errors,
        pending(),
        &mut options,
    );
    let driver = async {
        while server.received_requests().await.unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        keys.send(Ok(Input::Key(Key::Esc))).await.unwrap();
        // A second Esc, and Ctrl-D on the restored (non-empty) line, never exit.
        keys.send(Ok(Input::Key(Key::Esc))).await.unwrap();
        keys.send(Ok(Input::Key(Key::Eof))).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        drop(keys);
    };
    let (result, ()) = tokio::join!(chat, driver);
    result.unwrap();
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(
        agent.history().is_empty(),
        "cancelled turn must not be replayed"
    );
    let errors = String::from_utf8(errors).unwrap();
    assert!(
        errors.contains("cancelled; your message is back in the input line"),
        "{errors:?}"
    );
    let output = String::from_utf8(output).unwrap();
    // The next prompt shows the message again, ready to edit and resend.
    let (_, after) = output.rsplit_once("\n> ").unwrap();
    assert!(after.starts_with("hi\n"), "{output:?}");
    assert!(!output.contains("too late"));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}
