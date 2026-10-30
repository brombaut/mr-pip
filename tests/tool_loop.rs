//! Real HTTP adapter + agent tests. Fake handlers never access the workspace.
use hey_ben::{
    agent::{Agent, MessagesClient},
    api::{ApiError, ContentBlock, Message, MessagesRequest, Role},
    responses::{ResponsesClient, function_tool_declarations},
    terminal::{run_chat, spawn_input},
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
        .flat_map(|m| &m.content)
        .filter_map(|b| match b {
            ContentBlock::Other(o) if o["item"]["type"] == "function_call_output" => {
                Some(serde_json::from_str(o["item"]["output"].as_str().unwrap()).unwrap())
            }
            _ => None,
        })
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
    assert_eq!(out, b"You: Assistant: finished\nYou: \n");
    assert!(err.is_empty());
    assert_eq!(*log.lock().unwrap(), ["one", "two", "three"]);
    assert_eq!(agent.history().len(), 6);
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
        ResponseTemplate::new(500).set_body_json(json!({"error":{"message":"failed"}})),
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
        assert_eq!(agent.history().len(), 3);
        let retained = agent.history().to_vec();
        agent
            .send_message("new request, not a retry")
            .await
            .unwrap();
        assert_eq!(&agent.history()[..3], &retained);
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
    assert_eq!(agent.history().len(), 3);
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
        assert_eq!(agent.history().len(), 3);
        let results = history_outcomes(&agent);
        assert_eq!(results[0]["output"], "observed partial output");
        assert_eq!(results[0]["side_effects_uncertain"], !confirmation);
        assert_eq!(results[1]["reason"], "cancelled; not executed");
        assert!(
            String::from_utf8(errors)
                .unwrap()
                .contains("does not undo side effects")
        );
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
    run_chat(
        &mut agent,
        &mut input,
        &mut Vec::new(),
        &mut Vec::new(),
        entered.notified(),
    )
    .await
    .unwrap();
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    let results = history_outcomes(&agent);
    assert_eq!(results[0]["status"], "success");
    assert_eq!(results[1]["reason"], "cancelled; not executed");
}

#[tokio::test]
async fn tool_transport_rejects_invalid_history_before_http() {
    let server = MockServer::start().await;
    let client = client(&server);
    let registry = registry(Arc::default());
    let native = |item: Value| {
        serde_json::from_value(json!({"type":"__hey_ben_responses_item", "item":item})).unwrap()
    };
    let output = |id: &str| json!({"type":"function_call_output", "call_id":id, "output":"{}"});
    for items in [
        vec![],
        vec![output("wrong")],
        vec![output("a"), output("a")],
        vec![output("a"), output("b")],
    ] {
        let mut request = MessagesRequest {
            model: "test".into(),
            max_tokens: 256,
            messages: vec![
                Message::user("go"),
                Message {
                    role: Role::Assistant,
                    content: vec![native(fake_call("a", "one"))],
                },
            ],
        };
        if !items.is_empty() {
            request.messages.push(Message {
                role: Role::User,
                content: items.into_iter().map(&native).collect(),
            });
        }
        assert!(
            client
                .create_tool_message(&request, &registry)
                .await
                .is_err()
        );
    }
    assert!(bodies(&server).await.is_empty());
}
