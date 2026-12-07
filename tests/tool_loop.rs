//! Real HTTP adapter + agent tests. Fake handlers never access the workspace.
use mr_pip::{
    agent::{Agent, AgentEvent, ModelClient, Role, register_delegate},
    api::{ApiError, Request, user_message},
    chat::Approvals,
    line_editor::{Input as TerminalInput, spawn_input},
    render::Style,
    responses::{ResponsesClient, function_tool_declarations},
    terminal::{ChatOptions, run_chat, run_chat_with_prompts},
    tools::{
        Approval, Cancellation, Confirmation, ToolContext, ToolFuture, ToolOutcome, ToolRegistry,
    },
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    action: String,
}

fn context() -> ToolContext {
    ToolContext {
        workspace: "/unused-fake-workspace".into(),
        confirmation: None,
        cancellation: Cancellation::default(),
    }
}
fn call(id: &str, name: &str, arguments: &str) -> Value {
    json!({"type":"function_call", "id":format!("fc_{id}"), "call_id":id,
        "name":name, "arguments":arguments, "status":"completed", "future_metadata":true})
}
fn fake_call(id: &str, action: &str) -> Value {
    call(id, "fake", &json!({"action":action}).to_string())
}
fn reasoning() -> Value {
    json!({"type":"reasoning", "id":"rs_private", "summary":[],
        "encrypted_content":"opaque-private-signature", "future_metadata":{"keep":true}})
}
fn response(output: Vec<Value>) -> Value {
    json!({"id":"resp_test", "object":"response", "status":"completed", "model":"test",
        "output":output, "usage":{"input_tokens":1,"output_tokens":1}})
}
fn text() -> Value {
    json!({"type":"message", "id":"msg_final", "status":"completed", "role":"assistant",
        "content":[{"type":"output_text", "text":"finished", "annotations":[]}]})
}
fn ok(output: Vec<Value>) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(response(output))
}
async fn script(server: &MockServer, replies: Vec<ResponseTemplate>) {
    let count = replies.len() as u64;
    let index = AtomicUsize::new(0);
    Mock::given(method("POST"))
        .respond_with(move |_: &wiremock::Request| {
            replies
                .get(index.fetch_add(1, Ordering::SeqCst))
                .expect("unexpected retry")
                .clone()
        })
        .expect(count)
        .mount(server)
        .await;
}
fn client(server: &MockServer) -> ResponsesClient {
    ResponsesClient::new("fake-key", &server.uri()).unwrap()
}
fn agent(
    server: &MockServer,
    registry: ToolRegistry,
    context: ToolContext,
) -> Agent<ResponsesClient> {
    Agent::with_tools(client(server), "test", 256, registry, context).unwrap()
}
fn registry(log: Arc<Mutex<Vec<String>>>) -> ToolRegistry {
    let mut registry = ToolRegistry::default();
    registry
        .register("fake", "Fake test-only tool", move |input: Input, ctx| {
            let log = log.clone();
            async move {
                log.lock().unwrap().push(input.action.clone());
                match input.action.as_str() {
                    "confirm" => match ctx
                        .confirm("fake action; no real side effects".into())
                        .await
                    {
                        Approval::Approved => ToolOutcome::Success {
                            output: json!("approved"),
                        },
                        approval => ToolOutcome::Rejected {
                            reason: format!("{approval:?}"),
                        },
                    },
                    "fail" => ToolOutcome::Error {
                        message: "fake execution failed".into(),
                    },
                    "cancel" => {
                        ctx.cancellation.cancel();
                        ToolOutcome::Success {
                            output: json!("completed before cancellation"),
                        }
                    }
                    _ => ToolOutcome::Success {
                        output: json!(input.action),
                    },
                }
            }
        })
        .unwrap();
    registry
}
async fn bodies(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| r.body_json().unwrap())
        .collect()
}
fn outcomes(body: &Value) -> Vec<(String, Value)> {
    body["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["type"] == "function_call_output")
        .map(|v| {
            (
                v["call_id"].as_str().unwrap().into(),
                serde_json::from_str(v["output"].as_str().unwrap()).unwrap(),
            )
        })
        .collect()
}
fn history_outcomes(agent: &Agent<ResponsesClient>) -> Vec<Value> {
    agent
        .history()
        .iter()
        .filter(|item| item["type"] == "function_call_output")
        .map(|item| serde_json::from_str(item["output"].as_str().unwrap()).unwrap())
        .collect()
}

#[tokio::test]
async fn native_rounds_declarations_ids_order_reasoning_and_terminal_final_text() {
    let server = MockServer::start().await;
    let round = vec![
        reasoning(),
        text(),
        fake_call("a", "one"),
        fake_call("b", "two"),
    ];
    script(
        &server,
        vec![
            ok(round.clone()),
            ok(vec![fake_call("c", "three")]),
            ok(vec![text()]),
        ],
    )
    .await;
    let log = Arc::new(Mutex::new(Vec::new()));
    let registry = registry(log.clone());
    let declarations = function_tool_declarations(registry.definitions());
    let mut agent = agent(&server, registry, context());
    let mut input = spawn_input(std::io::Cursor::new(b"go\n")).unwrap();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    run_chat(
        &mut agent,
        &mut input,
        &mut out,
        &mut err,
        std::future::pending(),
    )
    .await
    .unwrap();
    assert_eq!(
        out,
        b"You: Assistant: finished\nAssistant: finished\nYou: \n"
    );
    assert_eq!(err, b"tool: [unrecognized tool] inputs=[redacted]\nresult: ok\ntool: [unrecognized tool] inputs=[redacted]\nresult: ok\ntool: [unrecognized tool] inputs=[redacted]\nresult: ok\n");
    assert_eq!(*log.lock().unwrap(), ["one", "two", "three"]);
    assert_eq!(agent.history().len(), 10);
    let requests = bodies(&server).await;
    assert_eq!(requests.len(), 3);
    for body in &requests {
        assert_eq!(body["tools"], json!(declarations));
        assert!(body.get("previous_response_id").is_none());
    }
    assert_eq!(&requests[1]["input"].as_array().unwrap()[1..5], &round);
    let outputs = outcomes(&requests[1]);
    assert_eq!(
        outputs,
        [
            ("a".into(), json!({"status":"success", "output":"one"})),
            ("b".into(), json!({"status":"success", "output":"two"}))
        ]
    );
    assert_eq!(requests[2]["input"][1], reasoning());
    assert_eq!(
        outcomes(&requests[2])
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>(),
        ["a", "b", "c"]
    );
    assert_eq!(
        requests[2]["input"].as_array().unwrap().len(),
        9,
        "no duplicated display text"
    );
}

#[tokio::test]
async fn tty_auto_approval_for_crew_tool_replaces_request_and_aligns_nested_output() {
    #[derive(Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct FetchInput {
        url: String,
    }

    let slow_url = "https://example.test/slow";
    let fast_url = "https://example.test/fast";
    let server = MockServer::start().await;
    script(
        &server,
        vec![
            ok(vec![call(
                "delegate",
                "delegate",
                &json!({"agent":"socks", "goal":"fetch", "context":"context", "done":"report", "report":"text"}).to_string(),
            )]),
            ok(vec![
                call(
                    "slow",
                    "web_fetch",
                    &json!({"url":slow_url}).to_string(),
                ),
                call(
                    "fast",
                    "web_fetch",
                    &json!({"url":fast_url}).to_string(),
                ),
            ]),
            ok(vec![text()]),
            ok(vec![text()]),
        ],
    )
    .await;

    let (confirmation, mut prompts) = Approvals::new();
    let mut root = ToolRegistry::default();
    register_delegate(&mut root).unwrap();
    let mut fetch = ToolRegistry::default();
    fetch
        .register(
            "web_fetch",
            "Fake local fetch",
            |input: FetchInput, ctx| async move {
                if input.url.ends_with("/slow") {
                    tokio::time::sleep(Duration::from_millis(450)).await;
                }
                match ctx.confirm(format!("web_fetch:\nGET {}", input.url)).await {
                    Approval::Approved => ToolOutcome::Success {
                        output: json!({"content":"local result"}),
                    },
                    approval => ToolOutcome::Rejected {
                        reason: format!("{approval:?}"),
                    },
                }
            },
        )
        .unwrap();
    let mut ctx = context();
    ctx.confirmation = Some(Arc::new(confirmation));
    let mut agent = agent(&server, root, ctx);
    agent.set_crew(vec![Role {
        name: "socks",
        instructions: "test socks".into(),
        model: None,
        api: None,
        registry: Some(fetch),
        custom: None,
    }]);

    let (line, mut input) = tokio::sync::mpsc::channel(1);
    line.send(Ok(TerminalInput::Line("go".into())))
        .await
        .unwrap();
    drop(line);
    let mut options = ChatOptions {
        style: Style {
            tty: true,
            ..Style::default()
        },
        detail: true,
        settings: json!({"approve":"guarded"}),
        ..ChatOptions::default()
    };
    let (mut output, mut errors) = (Vec::new(), Vec::new());
    run_chat_with_prompts(
        &mut agent,
        &mut input,
        &mut prompts,
        &mut output,
        &mut errors,
        std::future::pending(),
        &mut options,
    )
    .await
    .unwrap();
    let errors = String::from_utf8(errors).unwrap();
    for url in [slow_url, fast_url] {
        assert!(
            errors.contains(&format!(
                "    ⎿ socks#1: auto-approved (--purr):\n      | web_fetch:\n      | GET {url}\n      socks#1: result: ok (12 bytes)"
            )),
            "{errors:?}"
        );
    }
    // The slow request has legitimately outlived Held; the fast request is
    // approved immediately and its Requested line is replaced, not repeated.
    assert!(
        errors.contains(&format!("    ⎿ socks#1: web_fetch url=\"{slow_url}\"")),
        "{errors:?}"
    );
    assert!(
        !errors.contains(&format!("    ⎿ socks#1: web_fetch url=\"{fast_url}\"")),
        "{errors:?}"
    );
    assert_eq!(errors.matches("socks#1: auto-approved").count(), 2);
    assert!(!errors.contains("[y/N]"), "{errors:?}");
}

/// Two socks running at once (#116) each ask in their own name: every
/// approval, result and report line says which run it is.
#[tokio::test]
async fn crew_members_running_at_once_are_named_apart() {
    #[derive(Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct FetchInput {
        url: String,
    }

    let server = MockServer::start().await;
    let brief = |goal: &str| {
        json!({"agent":"socks", "goal":goal, "context":"c", "done":"d", "report":"r"}).to_string()
    };
    let (first, second) = (brief("first"), brief("second"));
    Mock::given(method("POST"))
        .respond_with(move |request: &wiremock::Request| {
            let body = String::from_utf8_lossy(&request.body);
            let output = match (
                body.contains("test socks"),
                body.contains("function_call_output"),
            ) {
                (false, false) => vec![
                    call("one", "delegate", &first),
                    call("two", "delegate", &second),
                ],
                (true, false) => {
                    let page = if body.contains("first") { "one" } else { "two" };
                    let url = format!("https://example.test/{page}");
                    vec![call(page, "web_fetch", &json!({ "url": url }).to_string())]
                }
                (_, true) => vec![text()],
            };
            ok(output)
        })
        // Mr. Pip's two requests and two for each socks.
        .expect(6)
        .mount(&server)
        .await;

    let (confirmation, mut prompts) = Approvals::new();
    let mut root = ToolRegistry::default();
    register_delegate(&mut root).unwrap();
    let mut fetch = ToolRegistry::default();
    fetch
        .register(
            "web_fetch",
            "Fake local fetch",
            |input: FetchInput, ctx| async move {
                match ctx.confirm(format!("web_fetch:\nGET {}", input.url)).await {
                    Approval::Approved => ToolOutcome::Success {
                        output: json!({"content":"local result"}),
                    },
                    approval => ToolOutcome::Rejected {
                        reason: format!("{approval:?}"),
                    },
                }
            },
        )
        .unwrap();
    let mut ctx = context();
    ctx.confirmation = Some(Arc::new(confirmation));
    let mut agent = agent(&server, root, ctx);
    agent.set_crew(vec![Role {
        name: "socks",
        instructions: "test socks".into(),
        model: None,
        api: None,
        registry: Some(fetch),
        custom: None,
    }]);

    let (line, mut input) = tokio::sync::mpsc::channel(1);
    line.send(Ok(TerminalInput::Line("go".into())))
        .await
        .unwrap();
    drop(line);
    let mut options = ChatOptions {
        style: Style {
            tty: true,
            ..Style::default()
        },
        detail: true,
        settings: json!({"approve":"guarded"}),
        ..ChatOptions::default()
    };
    let (mut output, mut errors) = (Vec::new(), Vec::new());
    run_chat_with_prompts(
        &mut agent,
        &mut input,
        &mut prompts,
        &mut output,
        &mut errors,
        std::future::pending(),
        &mut options,
    )
    .await
    .unwrap();
    let errors = String::from_utf8(errors).unwrap();
    for (label, page) in [("socks#1", "one"), ("socks#2", "two")] {
        for line in [
            format!(
                "    ⎿ {label}: auto-approved (--purr):\n      | web_fetch:\n      | GET https://example.test/{page}\n"
            ),
            format!("      {label}: result: ok (12 bytes)\n"),
            format!("    result: ok ({label})\n"),
        ] {
            assert!(errors.contains(&line), "{line:?} in {errors:?}");
        }
    }
}

/// The bar shows the session's cost as each request is counted, between tool
/// rounds and before any reply text, not only at the next prompt (#102).
#[tokio::test]
async fn tty_status_bar_shows_cost_between_tool_rounds() {
    let server = MockServer::start().await;
    let costed = |output: Vec<Value>, usd: f64| {
        let mut body = response(output);
        body["usage"]["cost"] = json!(usd);
        ResponseTemplate::new(200).set_body_json(body)
    };
    script(
        &server,
        vec![
            costed(vec![fake_call("one", "nap")], 0.25),
            costed(vec![fake_call("two", "nap")], 0.5),
            costed(vec![text()], 0.25),
        ],
    )
    .await;
    // Each tool call outlasts a few spinner ticks, so the bar is redrawn.
    let mut registry = ToolRegistry::default();
    registry
        .register("fake", "Slow fake tool", |_: Input, _| async {
            tokio::time::sleep(Duration::from_millis(350)).await;
            ToolOutcome::Success {
                output: json!("rested"),
            }
        })
        .unwrap();
    let mut agent = agent(&server, registry, context());
    let (line, mut input) = tokio::sync::mpsc::channel(1);
    line.send(Ok(TerminalInput::Line("go".into())))
        .await
        .unwrap();
    drop(line);
    let mut options = ChatOptions {
        style: Style {
            tty: true,
            ..Style::default()
        },
        detail: true,
        ..ChatOptions::default()
    };
    let (_, mut prompts) = Approvals::new();
    let (mut output, mut errors) = (Vec::new(), Vec::new());
    run_chat_with_prompts(
        &mut agent,
        &mut input,
        &mut prompts,
        &mut output,
        &mut errors,
        std::future::pending(),
        &mut options,
    )
    .await
    .unwrap();
    let errors = String::from_utf8(errors).unwrap();
    assert!(errors.contains("$0.25 · 1 context"), "{errors:?}");
    assert!(errors.contains("$0.75 · 1 context"), "{errors:?}");
    // Counted once each: the live bar's last total is the session's.
    assert_eq!(options.stats.brief(None), "$1.00 · 1 context");
}

#[derive(Clone)]
struct EventWriter(Arc<Mutex<Vec<u8>>>);
impl std::io::Write for EventWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn intermediate_text_and_safe_tool_events_are_visible_before_execution_and_final_failure() {
    #[derive(Deserialize, JsonSchema)]
    struct ReadInput {
        path: String,
        secret: String,
    }
    for fail_final in [false, true] {
        let server = MockServer::start().await;
        let mut intermediate = text();
        intermediate["content"][0]["text"] = json!("checking\u{1b}[2J");
        script(
            &server,
            vec![
                ok(vec![
                    reasoning(),
                    intermediate,
                    call(
                        "read",
                        "read_file",
                        &json!({"path":"src/demo.txt", "secret":"private-argument"}).to_string(),
                    ),
                    call("bad", "read_file", "{private-malformed"),
                ]),
                if fail_final {
                    ResponseTemplate::new(400)
                        .set_body_json(json!({"error":{"message":"final inference failed"}}))
                } else {
                    ok(vec![text()])
                },
            ],
        )
        .await;
        let (stdout, stderr) = (EventWriter(Arc::default()), EventWriter(Arc::default()));
        let (observed_out, observed_err) = (stdout.clone(), stderr.clone());
        let mut registry = ToolRegistry::default();
        registry.register("read_file", "Fake read", move |input: ReadInput, _| {
            assert_eq!(input.path, "src/demo.txt");
            assert_eq!(input.secret, "private-argument");
            // These bytes must have been written synchronously BEFORE execution.
            assert!(String::from_utf8_lossy(&observed_out.0.lock().unwrap()).contains("Assistant: checking�[2J\n"));
            assert_eq!(&*observed_err.0.lock().unwrap(), b"tool: read_file path=\"src/demo.txt\"\n");
            async { ToolOutcome::Success { output: json!({"content":"private-file-content", "secret":"private-output"}) } }
        }).unwrap();
        let mut agent = agent(&server, registry, context());
        run_chat(
            &mut agent,
            &mut spawn_input(std::io::Cursor::new(b"go\n")).unwrap(),
            &mut stdout.clone(),
            &mut stderr.clone(),
            std::future::pending(),
        )
        .await
        .unwrap();
        let out = String::from_utf8(stdout.0.lock().unwrap().clone()).unwrap();
        let err = String::from_utf8(stderr.0.lock().unwrap().clone()).unwrap();
        assert!(err.starts_with("tool: read_file path=\"src/demo.txt\"\nresult: ok (20 bytes)\ntool: read_file path=[invalid or unavailable]\nerror: tool failed (details withheld)\n"));
        assert_eq!(out.matches("Assistant: checking").count(), 1);
        assert_eq!(
            out.matches("Assistant: finished").count(),
            usize::from(!fail_final)
        );
        for display in [&out, &err] {
            assert!(!display.contains("private-"));
            assert!(!display.contains("opaque-private-signature"));
            assert!(!display.contains('\u{1b}'));
        }
        assert_eq!(agent.history().len(), if fail_final { 7 } else { 8 });
    }
}

struct FailAfter(usize);
impl std::io::Write for FailAfter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > self.0 {
            return Err(std::io::Error::other("event display failed"));
        }
        self.0 -= bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn event_writer_failure_cancels_but_finalizes_unexecuted_calls_and_history() {
    for fail_stdout in [true, false] {
        let server = MockServer::start().await;
        script(&server, vec![ok(vec![text(), fake_call("a", "never")])]).await;
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut agent = agent(&server, registry(log.clone()), context());
        let mut input = spawn_input(std::io::Cursor::new(b"go\n")).unwrap();
        let error = if fail_stdout {
            run_chat(
                &mut agent,
                &mut input,
                &mut FailAfter(5),
                &mut Vec::new(),
                std::future::pending(),
            )
            .await
        } else {
            run_chat(
                &mut agent,
                &mut input,
                &mut Vec::new(),
                &mut FailAfter(0),
                std::future::pending(),
            )
            .await
        }
        .unwrap_err();
        assert_eq!(error.to_string(), "event display failed");
        assert!(log.lock().unwrap().is_empty());
        assert_eq!(agent.history().len(), 4);
        assert_eq!(
            history_outcomes(&agent)[0],
            json!({"status":"interrupted", "output":null, "reason":"cancelled; not executed", "side_effects_uncertain":false})
        );
    }
}

struct Deny;
impl Confirmation for Deny {
    fn confirm(&self, _: String) -> ToolFuture<Approval> {
        Box::pin(async { Approval::Denied })
    }
}

#[tokio::test]
async fn recoverable_unknown_malformed_denied_unavailable_and_execution_errors() {
    for available in [false, true] {
        let server = MockServer::start().await;
        script(
            &server,
            vec![
                ok(vec![
                    call("a", "unknown", "{}"),
                    call("b", "fake", "{bad"),
                    call("c", "fake", r#"{"action":7}"#),
                    fake_call("d", "confirm"),
                    fake_call("e", "fail"),
                ]),
                ok(vec![text()]),
            ],
        )
        .await;
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut ctx = context();
        if available {
            ctx.confirmation = Some(Arc::new(Deny));
        }
        let mut agent = agent(&server, registry(log.clone()), ctx);
        agent.send_message("go").await.unwrap();
        let requests = bodies(&server).await;
        let outputs = outcomes(&requests[1]);
        assert_eq!(
            outputs
                .iter()
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "c", "d", "e"]
        );
        assert_eq!(
            outputs
                .iter()
                .map(|(_, v)| v["status"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["error", "error", "error", "rejected", "error"]
        );
        assert!(
            outputs[0].1["message"]
                .as_str()
                .unwrap()
                .contains("available tools: [\"fake\"]")
        );
        assert_eq!(
            outputs[3].1["reason"],
            if available { "Denied" } else { "Unavailable" }
        );
        assert_eq!(*log.lock().unwrap(), ["confirm", "fail"]);
    }
}

#[tokio::test]
async fn completed_round_survives_later_http_or_malformed_failure_and_explicit_new_turn() {
    for failure in [
        ResponseTemplate::new(400).set_body_json(json!({"error":{"message":"failed"}})),
        ResponseTemplate::new(200).set_body_raw("{bad", "application/json"),
    ] {
        let server = MockServer::start().await;
        script(
            &server,
            vec![
                ok(vec![reasoning(), fake_call("a", "one")]),
                failure,
                ok(vec![text()]),
            ],
        )
        .await;
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut agent = agent(&server, registry(log.clone()), context());
        assert!(agent.send_message("go").await.is_err());
        assert_eq!(agent.history().len(), 4);
        let retained = agent.history().to_vec();
        agent
            .send_message("new request, not a retry")
            .await
            .unwrap();
        assert_eq!(&agent.history()[..4], &retained);
        assert_eq!(*log.lock().unwrap(), ["one"]);
        let requests = bodies(&server).await;
        assert_eq!(requests.len(), 3);
        assert_eq!(outcomes(&requests[1]), outcomes(&requests[2]));
        assert_eq!(requests[2]["input"][1], reasoning());
        assert_eq!(
            requests[2]["input"].as_array().unwrap().last().unwrap()["content"][0]["text"],
            "new request, not a retry"
        );
    }
}

#[tokio::test]
async fn malformed_calls_and_incomplete_calls_never_execute_or_commit() {
    let good = fake_call("a", "one");
    let mut invalid = vec![response(vec![good.clone(), good.clone()])];
    for (key, value) in [
        ("call_id", json!("")),
        ("call_id", json!(null)),
        ("id", json!("")),
        ("arguments", json!({})),
        ("status", json!("in_progress")),
    ] {
        let mut call = good.clone();
        call[key] = value;
        invalid.push(response(vec![call]));
    }
    let mut truncated = response(vec![good]);
    truncated["status"] = json!("incomplete");
    truncated["incomplete_details"] = json!({"reason":"max_output_tokens"});
    invalid.push(truncated);
    for bad in invalid {
        let server = MockServer::start().await;
        script(
            &server,
            vec![
                ok(vec![text()]),
                ResponseTemplate::new(200).set_body_json(bad),
                ok(vec![text()]),
            ],
        )
        .await;
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut agent = agent(&server, registry(log.clone()), context());
        agent.send_message("existing").await.unwrap();
        let before = agent.history().to_vec();
        assert!(agent.send_message("bad").await.is_err());
        assert_eq!(agent.history(), before);
        assert!(log.lock().unwrap().is_empty());
        agent.send_message("new").await.unwrap();
        assert_eq!(
            bodies(&server).await[2]["input"].as_array().unwrap().len(),
            3
        );
    }
}

#[tokio::test]
async fn reused_call_id_after_execution_is_rejected_without_reexecution() {
    let server = MockServer::start().await;
    script(
        &server,
        vec![
            ok(vec![fake_call("a", "one")]),
            ok(vec![fake_call("a", "two")]),
            ok(vec![text()]),
        ],
    )
    .await;
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut agent = agent(&server, registry(log.clone()), context());
    assert!(agent.send_message("go").await.is_err());
    assert_eq!(agent.history().len(), 3);
    agent.send_message("new").await.unwrap();
    assert_eq!(*log.lock().unwrap(), ["one"]);
    assert_eq!(outcomes(&bodies(&server).await[2]).len(), 1);
}

#[tokio::test]
async fn invalid_input_empty_registry_and_precancelled_turn_make_no_http_requests() {
    let server = MockServer::start().await;
    assert!(
        Agent::with_tools(
            client(&server),
            "test",
            256,
            ToolRegistry::default(),
            context()
        )
        .is_err()
    );
    let mut agent = agent(&server, registry(Arc::default()), context());
    assert!(agent.send_message(" \t").await.is_err());
    let cancellation = Cancellation::default();
    cancellation.cancel();
    assert!(matches!(
        agent
            .send_message_with_cancellation("go", cancellation)
            .await,
        Err(ApiError::Cancelled)
    ));
    assert!(agent.history().is_empty());
    assert!(bodies(&server).await.is_empty());
}

#[tokio::test]
async fn cancellation_between_calls_keeps_completed_result_and_valid_next_request() {
    let server = MockServer::start().await;
    script(
        &server,
        vec![
            ok(vec![fake_call("a", "cancel"), fake_call("b", "never")]),
            ok(vec![text()]),
        ],
    )
    .await;
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut agent = agent(&server, registry(log.clone()), context());
    assert!(matches!(
        agent.send_message("go").await,
        Err(ApiError::Cancelled)
    ));
    assert_eq!(agent.history().len(), 5);
    let results = history_outcomes(&agent);
    assert_eq!(
        results[0],
        json!({"status":"success", "output":"completed before cancellation"})
    );
    assert_eq!(results[1]["status"], "interrupted");
    assert_eq!(results[1]["side_effects_uncertain"], false);
    agent.send_message("new").await.unwrap();
    assert_eq!(*log.lock().unwrap(), ["cancel"]);
    assert_eq!(outcomes(&bodies(&server).await[1]).len(), 2);
}

struct PendingPrompt {
    entered: Arc<Notify>,
    active: Arc<AtomicBool>,
}
struct Invalidate(Arc<AtomicBool>);
impl Drop for Invalidate {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}
impl Confirmation for PendingPrompt {
    fn confirm(&self, _: String) -> ToolFuture<Approval> {
        let (entered, active) = (self.entered.clone(), self.active.clone());
        Box::pin(async move {
            active.store(true, Ordering::SeqCst);
            let _guard = Invalidate(active);
            entered.notify_one();
            std::future::pending().await
        })
    }
}

#[tokio::test]
async fn terminal_shutdown_awaits_execution_cleanup_or_invalidates_confirmation_and_commits() {
    for confirmation in [false, true] {
        let server = MockServer::start().await;
        script(
            &server,
            vec![
                ok(vec![
                    reasoning(),
                    fake_call("a", "wait"),
                    fake_call("b", "never"),
                ]),
                ok(vec![text()]),
            ],
        )
        .await;
        let (entered, active, cleaned, starts) = (
            Arc::new(Notify::new()),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicUsize::new(0)),
        );
        let mut registry = ToolRegistry::default();
        let (e, c, s) = (entered.clone(), cleaned.clone(), starts.clone());
        registry
            .register(
                "fake",
                "Fake cancellable test-only tool",
                move |_: Input, ctx| {
                    let (e, c, s) = (e.clone(), c.clone(), s.clone());
                    async move {
                        s.fetch_add(1, Ordering::SeqCst);
                        if confirmation {
                            assert_eq!(
                                ctx.confirm("fake action".into()).await,
                                Approval::Cancelled
                            );
                        } else {
                            e.notify_one();
                            ctx.cancellation.cancelled().await;
                        }
                        // Async cleanup must complete, not merely have its future dropped.
                        tokio::time::sleep(Duration::from_millis(10)).await;
                        c.store(true, Ordering::SeqCst);
                        ToolOutcome::Interrupted {
                            output: json!("observed partial output"),
                            reason: "cancelled after start".into(),
                            side_effects_uncertain: !confirmation,
                        }
                    }
                },
            )
            .unwrap();
        let mut ctx = context();
        if confirmation {
            ctx.confirmation = Some(Arc::new(PendingPrompt {
                entered: entered.clone(),
                active: active.clone(),
            }));
        }
        let mut agent = agent(&server, registry, ctx);
        let mut input = spawn_input(std::io::Cursor::new(b"go\n")).unwrap();
        let (mut output, mut errors) = (Vec::new(), Vec::new());
        tokio::time::timeout(
            Duration::from_secs(2),
            run_chat(
                &mut agent,
                &mut input,
                &mut output,
                &mut errors,
                entered.notified(),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(cleaned.load(Ordering::SeqCst));
        assert!(
            !active.load(Ordering::SeqCst),
            "abandoned fake prompt invalidated"
        );
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert_eq!(agent.history().len(), 6);
        let results = history_outcomes(&agent);
        assert_eq!(results[0]["output"], "observed partial output");
        assert_eq!(results[0]["side_effects_uncertain"], !confirmation);
        assert_eq!(results[1]["reason"], "cancelled; not executed");
        let errors = String::from_utf8(errors).unwrap();
        assert!(errors.contains("does not undo side effects"));
        assert!(errors.contains(&format!(
            "result: interrupted (side_effects_uncertain={})",
            !confirmation
        )));
        assert!(errors.contains("result: cancelled; not executed (side_effects_uncertain=false)"));
        assert!(!errors.contains("observed partial output"));
        assert_eq!(errors.matches("tool: ").count(), 2);
        assert!(!errors.contains("result: ok"));
        agent.send_message("new after shutdown").await.unwrap();
        let requests = bodies(&server).await;
        assert_eq!(requests.len(), 2, "no post-cancel inference or retry");
        assert_eq!(outcomes(&requests[1]).len(), 2);
        assert_eq!(requests[1]["input"][1], reasoning());
        assert_eq!(starts.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn cancellation_during_inference_preserves_only_already_completed_rounds() {
    for after_round in [false, true] {
        let server = MockServer::start().await;
        let mut replies = Vec::new();
        if after_round {
            replies.push(ok(vec![fake_call("a", "one")]));
        }
        replies.push(ok(vec![text()]).set_delay(Duration::from_secs(30)));
        replies.push(ok(vec![text()]));
        script(&server, replies).await;
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut agent = agent(&server, registry(log.clone()), context());
        let cancellation = Cancellation::default();
        let target = if after_round { 2 } else { 1 };
        let cancel = async {
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    if server.received_requests().await.unwrap().len() == target {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .unwrap();
            cancellation.cancel();
        };
        let (result, ()) = tokio::join!(
            agent.send_message_with_cancellation("cancelled", cancellation.clone()),
            cancel
        );
        assert!(matches!(result, Err(ApiError::Cancelled)));
        assert_eq!(agent.history().len(), if after_round { 3 } else { 0 });
        agent.send_message("new").await.unwrap();
        assert_eq!(log.lock().unwrap().len(), usize::from(after_round));
        let requests = bodies(&server).await;
        assert_eq!(requests.len(), target + 1);
        assert_eq!(
            outcomes(requests.last().unwrap()).len(),
            usize::from(after_round)
        );
    }
}

#[tokio::test]
async fn terminal_cancellation_between_immediately_ready_calls_stops_new_execution() {
    let server = MockServer::start().await;
    script(
        &server,
        vec![ok(vec![fake_call("a", "one"), fake_call("b", "never")])],
    )
    .await;
    let entered = Arc::new(Notify::new());
    let starts = Arc::new(AtomicUsize::new(0));
    let (e, s) = (entered.clone(), starts.clone());
    let mut registry = ToolRegistry::default();
    registry
        .register("fake", "Fake immediately-ready tool", move |_: Input, _| {
            let (e, s) = (e.clone(), s.clone());
            async move {
                s.fetch_add(1, Ordering::SeqCst);
                e.notify_one();
                ToolOutcome::Success {
                    output: json!("completed"),
                }
            }
        })
        .unwrap();
    let mut agent = agent(&server, registry, context());
    let mut input = spawn_input(std::io::Cursor::new(b"go\n")).unwrap();
    let mut errors = Vec::new();
    run_chat(
        &mut agent,
        &mut input,
        &mut Vec::new(),
        &mut errors,
        entered.notified(),
    )
    .await
    .unwrap();
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    let results = history_outcomes(&agent);
    assert_eq!(results[0]["status"], "success");
    assert_eq!(results[1]["reason"], "cancelled; not executed");
    let errors = String::from_utf8(errors).unwrap();
    assert!(errors.starts_with("tool: [unrecognized tool] inputs=[redacted]\nresult: ok\ntool: [unrecognized tool] inputs=[redacted]\nresult: cancelled; not executed (side_effects_uncertain=false)\n"));
    assert!(!errors.contains("completed"));
}

#[tokio::test]
async fn tool_transport_rejects_invalid_history_before_http() {
    let server = MockServer::start().await;
    let client = client(&server);
    let registry = registry(Arc::default());
    let output = |id: &str| json!({"type":"function_call_output", "call_id":id, "output":"{}"});
    for items in [
        vec![],
        vec![output("wrong")],
        vec![output("a"), output("a")],
        vec![output("a"), output("b")],
    ] {
        let mut request = Request {
            model: "test".into(),
            instructions: None,
            max_output_tokens: 256,
            input: vec![user_message("go"), fake_call("a", "one")],
            api: None,
        };
        request.input.extend(items);
        assert!(client.create_with_tools(&request, &registry).await.is_err());
    }
    assert!(bodies(&server).await.is_empty());
}

/// Server-sent events, as a Responses server streams them (#62).
fn sse(events: &[Value]) -> ResponseTemplate {
    let body: String = events
        .iter()
        .map(|event| format!("event: {}\r\ndata: {event}\r\n\r\n", event["type"]))
        .collect();
    ResponseTemplate::new(200).set_body_raw(body, "text/event-stream; charset=utf-8")
}
fn delta(part: u64, text: &str) -> Value {
    json!({"type":"response.output_text.delta", "output_index":0, "content_index":part, "delta":text})
}

#[tokio::test]
async fn streamed_text_arrives_early_and_the_tool_call_only_when_complete() {
    let said = json!({"type":"message", "id":"msg_1", "status":"completed", "role":"assistant",
        "content":[{"type":"output_text", "text":"Looking.\n\nNow", "annotations":[]}]});
    let streamed = sse(&[
        json!({"type":"response.created", "response":{"status":"in_progress"}}),
        delta(0, "Look"),
        delta(0, "ing.\n\nNow"),
        // Not the first text part, and a call still in pieces: neither is shown or run.
        delta(1, "other part"),
        json!({"type":"response.function_call_arguments.delta", "delta":"{\"action\":\"ok"}),
        json!({"type":"response.completed", "response":response(vec![said, fake_call("a", "ok")])}),
    ]);
    let server = MockServer::start().await;
    // The second reply is plain JSON: a server that does not stream still works.
    script(&server, vec![streamed.clone(), ok(vec![text()])]).await;
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut agent = agent(&server, registry(log.clone()), context());
    let mut seen = Vec::new();
    let reply = agent
        .send_message_with_events("go", Cancellation::default(), &mut |event| {
            seen.push(match event {
                AgentEvent::TextDelta(text) => format!("delta {text}"),
                AgentEvent::UnseenDelta(chars) => format!("unseen {chars}"),
                AgentEvent::AssistantText(text) => format!("text {text}"),
                AgentEvent::Tool(_) => {
                    format!("tool after {} action(s)", log.lock().unwrap().len())
                }
                _ => return,
            });
        })
        .await
        .unwrap();
    assert_eq!(
        seen,
        [
            "delta Look",
            "delta ing.\n\nNow",
            "unseen 10",
            "unseen 13",
            "text Looking.\n\nNow",
            "tool after 0 action(s)",
            "tool after 1 action(s)"
        ]
    );
    assert_eq!(*log.lock().unwrap(), ["ok"]);
    assert_eq!(reply.output, [text()]);
    assert_eq!(bodies(&server).await[0]["stream"], true);

    // In the chat, streamed text is printed once, in the usual format.
    let server = MockServer::start().await;
    script(&server, vec![streamed, ok(vec![text()])]).await;
    let mut agent = agent_for(&server);
    let mut input = spawn_input(std::io::Cursor::new(b"go\n")).unwrap();
    let mut out = Vec::new();
    run_chat(
        &mut agent,
        &mut input,
        &mut out,
        &mut Vec::new(),
        std::future::pending(),
    )
    .await
    .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "You: Assistant: Looking.\n\nNow\nAssistant: finished\nYou: \n"
    );
}
fn agent_for(server: &MockServer) -> Agent<ResponsesClient> {
    agent(server, registry(Arc::default()), context())
}

#[tokio::test]
async fn a_stream_that_fails_or_stops_early_is_an_error_and_runs_nothing() {
    let call = response(vec![fake_call("a", "ok")]);
    for events in [
        // Cut off before the response completed.
        vec![delta(0, "partial")],
        vec![
            delta(0, "partial"),
            json!({"type":"response.failed", "response":call}),
        ],
        vec![json!({"type":"error", "message":"overloaded"})],
    ] {
        let server = MockServer::start().await;
        script(&server, vec![sse(&events)]).await;
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut agent = agent(&server, registry(log.clone()), context());
        let error = agent.send_message("go").await.unwrap_err();
        assert!(matches!(error, ApiError::InvalidResponse(_)), "{error}");
        assert!(log.lock().unwrap().is_empty());
        assert!(agent.history().is_empty());
    }
}
