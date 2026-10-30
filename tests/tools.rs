use hey_ben::tools::{
    Approval, Cancellation, Confirmation, ToolCall, ToolContext, ToolFuture, ToolOutcome,
    ToolRegistry,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::sync::Notify;
use tokio::time::{Duration, timeout};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EchoInput {
    text: String,
    count: Option<u32>,
}

fn context() -> ToolContext {
    ToolContext {
        workspace: "/configured/workspace".into(),
        confirmation: None,
        cancellation: Cancellation::default(),
    }
}

fn call(id: &str, name: &str, arguments: &str) -> ToolCall {
    ToolCall {
        call_id: id.into(),
        name: name.into(),
        arguments: arguments.into(),
    }
}

fn registry(executions: Arc<AtomicUsize>) -> ToolRegistry {
    let mut tools = ToolRegistry::default();
    tools
        .register::<EchoInput, _, _>("echo", "Repeat text", move |input, context| {
            executions.fetch_add(1, Ordering::SeqCst);
            async move {
                assert_eq!(context.workspace.to_str(), Some("/configured/workspace"));
                ToolOutcome::Success {
                    output: json!({"text": input.text, "count": input.count}),
                }
            }
        })
        .unwrap();
    tools
}

#[test]
fn schemas_names_and_descriptions_are_registered_independently() {
    let tools = registry(Arc::default());
    let definition = tools.definitions().next().unwrap();
    assert_eq!(definition.name, "echo");
    assert_eq!(definition.description, "Repeat text");
    assert_eq!(definition.input_schema["title"], "EchoInput");
    assert_eq!(definition.input_schema["type"], "object");
    assert_eq!(definition.input_schema["required"], json!(["text"]));
    assert_eq!(
        definition.input_schema["properties"]["text"]["type"],
        "string"
    );
    assert_eq!(definition.input_schema["additionalProperties"], false);
    assert!(definition.input_schema["properties"].get("count").is_some());
}

#[test]
fn responses_declarations_use_native_shape_and_preserve_generated_schema() {
    let executions = Arc::new(AtomicUsize::new(0));
    let tools = registry(executions.clone());
    let declarations = hey_ben::responses::function_tool_declarations(tools.definitions());
    let definition = tools.definitions().next().unwrap();
    assert_eq!(
        declarations,
        vec![json!({
            "type": "function",
            "name": "echo",
            "description": "Repeat text",
            "parameters": definition.input_schema,
            "strict": false,
        })]
    );
    assert!(declarations[0].get("function").is_none());
    assert!(declarations[0].get("input_schema").is_none());
    assert_eq!(executions.load(Ordering::SeqCst), 0);
    assert!(
        hey_ben::responses::function_tool_declarations(ToolRegistry::default().definitions())
            .is_empty()
    );
}

#[tokio::test]
async fn duplicate_and_invalid_registration_does_not_replace_handlers() {
    let mut tools = registry(Arc::default());
    for (name, description) in [
        ("echo", "Another echo"),
        ("", "Empty"),
        ("bad name", "Bad"),
        ("valid", " "),
    ] {
        assert!(
            tools
                .register::<EchoInput, _, _>(name, description, |_, _| async {
                    unreachable!("invalid registration must not execute")
                })
                .is_err()
        );
    }
    assert!(
        tools
            .register::<String, _, _>("scalar", "Not an object", |_, _| async { unreachable!() })
            .is_err()
    );
    assert_eq!(tools.definitions().count(), 1);
    let result = tools
        .dispatch(
            &call("original", "echo", r#"{"text":"still works"}"#),
            &context(),
        )
        .await;
    assert_eq!(
        result.outcome,
        ToolOutcome::Success {
            output: json!({"text":"still works","count":null})
        }
    );
}

#[tokio::test]
async fn malformed_and_unknown_calls_are_matched_recoverable_results() {
    let executions = Arc::new(AtomicUsize::new(0));
    let tools = registry(executions.clone());
    let calls: Vec<_> = [
        "{",
        "null",
        "[]",
        "{}",
        r#"{"text":42}"#,
        r#"{"text":"secret","extra":true}"#,
        r#"{"text":"x","count":-1}"#,
    ]
    .into_iter()
    .enumerate()
    .map(|(i, arguments)| call(&i.to_string(), "echo", arguments))
    .chain([
        call("unknown", "missing", "{}"),
        call("good", "echo", r#"{"text":"ok","count":2}"#),
    ])
    .collect();
    let results = tools.dispatch_all(&calls, &context()).await;
    assert_eq!(results.len(), calls.len());
    for (request, result) in calls.iter().zip(&results) {
        assert_eq!(request.call_id, result.call_id);
    }
    for result in &results[..results.len() - 1] {
        assert!(matches!(result.outcome, ToolOutcome::Error { .. }));
        assert!(
            !serde_json::to_string(&result.outcome)
                .unwrap()
                .contains("secret")
        );
    }
    assert_eq!(
        results.last().unwrap().outcome,
        ToolOutcome::Success {
            output: json!({"text":"ok","count":2})
        }
    );
    assert_eq!(executions.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn validation_details_reach_the_matched_result_without_argument_contents() {
    let executions = Arc::new(AtomicUsize::new(0));
    let tools = registry(executions.clone());
    let cases = [
        (
            "missing",
            r#"{}"#,
            "invalid tool input: category=missing_field; path=$; supply required field \"text\"",
        ),
        (
            "type",
            r#"{"text":"private-value","count":"private-token"}"#,
            "invalid tool input: category=invalid_type; path=$[\"count\"]; expected [\"integer\",\"null\"]; use the type declared in the input schema",
        ),
        (
            "unknown",
            r#"{"text":"private-value","private-field":"private-token"}"#,
            "invalid tool input: category=unknown_field; path=$[redacted field]; remove unrecognized fields; use only fields declared in the input schema",
        ),
        (
            "range",
            r#"{"text":"private-value","count":-987654321}"#,
            "invalid tool input: category=invalid_value; path=$[\"count\"]; use a value allowed by the input schema; check ranges, enum choices, and tool constraints",
        ),
        (
            "syntax",
            r#"{"text":"private-value",}"#,
            "invalid tool input: category=invalid_json; path=$; supply a valid JSON object (line 1, column 25)",
        ),
        (
            "object",
            r#"["private-value"]"#,
            "invalid tool input: category=invalid_type; path=$; tool arguments must be a JSON object",
        ),
    ];
    let calls: Vec<_> = cases
        .iter()
        .map(|(id, args, _)| call(id, "echo", args))
        .collect();
    let results = tools.dispatch_all(&calls, &context()).await;
    for ((id, arguments, message), result) in cases.iter().zip(results) {
        assert_eq!(result.call_id, *id);
        assert_eq!(
            result.outcome,
            ToolOutcome::Error {
                message: (*message).into()
            },
            "{id}"
        );
        let encoded = serde_json::to_string(&result.outcome).unwrap();
        for secret in [
            "private-value",
            "private-token",
            "private-field",
            "987654321",
        ] {
            assert!(!encoded.contains(secret), "{id}: {encoded}");
        }
        assert!(!encoded.contains(arguments));
    }
    assert_eq!(executions.load(Ordering::SeqCst), 0);
}

#[derive(Deserialize, JsonSchema)]
#[allow(dead_code)] // Test-only input exercising nested and value-bearing Serde errors.
struct NestedInput {
    items: Option<Vec<EchoInput>>,
    labels: Option<std::collections::BTreeMap<String, u32>>,
    mode: Option<TestMode>,
    #[serde(default, deserialize_with = "reject_custom")]
    custom: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
enum TestMode {
    Allowed,
}

fn reject_custom<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let value = String::deserialize(deserializer)?;
    Err(serde::de::Error::custom(format!("custom secret: {value}")))
}

#[tokio::test]
async fn nested_paths_map_keys_enum_values_and_custom_errors_are_sanitized() {
    let mut tools = ToolRegistry::default();
    tools
        .register::<NestedInput, _, _>("nested", "Nested validation", |_, _| async {
            unreachable!("invalid inputs never execute")
        })
        .unwrap();
    for (id, arguments, category, path, action) in [
        (
            "nested-missing",
            r#"{"items":[{}]}"#,
            "missing_field",
            "$[\"items\"][0]",
            "supply required field \"text\"",
        ),
        (
            "nested-type",
            r#"{"items":[{"text":"private-value","count":"private-token"}]}"#,
            "invalid_type",
            "$[\"items\"][0][\"count\"]",
            "expected [\"integer\",\"null\"]",
        ),
        (
            "map",
            r#"{"labels":{"private-key":"private-token"}}"#,
            "invalid_type",
            "$[\"labels\"][redacted field]",
            "expected \"integer\"",
        ),
        (
            "enum",
            r#"{"mode":"private-variant"}"#,
            "invalid_value",
            "$[\"mode\"]",
            "enum choices",
        ),
        (
            "custom",
            r#"{"custom":"private-custom"}"#,
            "invalid_value",
            "$[\"custom\"]",
            "tool constraints",
        ),
    ] {
        let result = tools
            .dispatch(&call(id, "nested", arguments), &context())
            .await;
        assert_eq!(result.call_id, id);
        let ToolOutcome::Error { ref message } = result.outcome else {
            panic!("expected error")
        };
        assert!(
            message.contains(&format!("category={category}; path={path};")),
            "{id}: {message}"
        );
        assert!(message.contains(action), "{id}: {message}");
        let encoded = serde_json::to_string(&result.outcome).unwrap();
        assert!(!encoded.contains("private-"), "{id}: {encoded}");
        assert!(!encoded.contains("custom secret"), "{id}: {encoded}");
    }
}

#[tokio::test]
async fn unknown_tool_names_and_available_names_reach_the_matched_result() {
    let mut tools = registry(Arc::default());
    tools
        .register::<EchoInput, _, _>("another", "Another tool", |_, _| async {
            unreachable!("unknown tool must not execute")
        })
        .unwrap();
    for (tools, available) in [
        (tools, r#"["echo","another"]"#),
        (ToolRegistry::default(), "[]"),
    ] {
        let result = tools
            .dispatch(
                &call(
                    "unknown-id",
                    "missing\n\"tool",
                    r#"{"secret":"private-token"}"#,
                ),
                &context(),
            )
            .await;
        assert_eq!(result.call_id, "unknown-id");
        assert_eq!(
            result.outcome,
            ToolOutcome::Error {
                message: format!(
                    r#"unknown tool "missing\n\"tool"; available tools: {available}; choose a listed tool name"#
                ),
            }
        );
    }
}

struct FixedApproval(Approval);
impl Confirmation for FixedApproval {
    fn confirm(&self, action: String) -> ToolFuture<Approval> {
        assert_eq!(action, "exact proposed action");
        let approval = self.0;
        Box::pin(async move { approval })
    }
}

#[tokio::test]
async fn confirmation_denial_unavailable_and_execution_failure_are_distinct() {
    let executions = Arc::new(AtomicUsize::new(0));
    let observed = executions.clone();
    let mut tools = ToolRegistry::default();
    tools
        .register::<EchoInput, _, _>("guarded", "Fake guarded tool", move |_, context| {
            let observed = observed.clone();
            async move {
                match context.confirm("exact proposed action".into()).await {
                    Approval::Approved => {
                        observed.fetch_add(1, Ordering::SeqCst);
                        ToolOutcome::Error {
                            message: "fake execution failure".into(),
                        }
                    }
                    approval => ToolOutcome::Rejected {
                        reason: format!("{approval:?}"),
                    },
                }
            }
        })
        .unwrap();
    let mut context = context();
    for approval in [None, Some(Approval::Denied), Some(Approval::Approved)] {
        context.confirmation =
            approval.map(|a| Arc::new(FixedApproval(a)) as Arc<dyn Confirmation>);
        let result = tools
            .dispatch(&call("id", "guarded", r#"{"text":"ok"}"#), &context)
            .await;
        match approval {
            None => assert_eq!(
                result.outcome,
                ToolOutcome::Rejected {
                    reason: "Unavailable".into()
                }
            ),
            Some(Approval::Denied) => assert_eq!(
                result.outcome,
                ToolOutcome::Rejected {
                    reason: "Denied".into()
                }
            ),
            _ => assert_eq!(
                result.outcome,
                ToolOutcome::Error {
                    message: "fake execution failure".into()
                }
            ),
        }
    }
    assert_eq!(executions.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn async_dispatch_allows_other_tasks_and_awaits_cancellation_cleanup() {
    let started = Arc::new(Notify::new());
    let cleaned = Arc::new(AtomicUsize::new(0));
    let executions = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolRegistry::default();
    let (signal, cleanup, executed) = (started.clone(), cleaned.clone(), executions.clone());
    tools
        .register::<EchoInput, _, _>("wait", "Fake async work", move |_, context| {
            let (signal, cleanup, executed) = (signal.clone(), cleanup.clone(), executed.clone());
            async move {
                executed.fetch_add(1, Ordering::SeqCst);
                signal.notify_one();
                context.cancellation.cancelled().await;
                tokio::task::yield_now().await; // explicit cleanup before finalization
                cleanup.fetch_add(1, Ordering::SeqCst);
                ToolOutcome::Interrupted {
                    output: json!({"observed":"partial"}),
                    reason: "cancelled during execution".into(),
                    side_effects_uncertain: true,
                }
            }
        })
        .unwrap();
    let context = context();
    let calls = [
        call("started", "wait", r#"{"text":"x"}"#),
        call("unstarted", "wait", r#"{"text":"y"}"#),
    ];
    let cancel = async {
        started.notified().await;
        tokio::task::yield_now().await;
        context.cancellation.cancel();
    };
    let (results, ()) = timeout(Duration::from_secs(1), async {
        tokio::join!(tools.dispatch_all(&calls, &context), cancel)
    })
    .await
    .expect("dispatch must not block the async polling thread");
    assert_eq!(executions.load(Ordering::SeqCst), 1);
    assert_eq!(cleaned.load(Ordering::SeqCst), 1);
    assert_eq!(results[0].call_id, "started");
    assert!(
        matches!(&results[0].outcome, ToolOutcome::Interrupted { output, side_effects_uncertain: true, .. } if output["observed"] == "partial")
    );
    assert_eq!(results[1].call_id, "unstarted");
    assert!(matches!(
        results[1].outcome,
        ToolOutcome::Interrupted {
            side_effects_uncertain: false,
            ..
        }
    ));
}

#[tokio::test]
async fn cancellation_before_and_between_calls_never_executes_pending_calls() {
    let executions = Arc::new(AtomicUsize::new(0));
    let executed = executions.clone();
    let mut tools = ToolRegistry::default();
    tools
        .register::<EchoInput, _, _>("finish", "Finish before cancellation", move |_, context| {
            executed.fetch_add(1, Ordering::SeqCst);
            async move {
                context.cancellation.cancel();
                ToolOutcome::Success {
                    output: Value::String("completed".into()),
                }
            }
        })
        .unwrap();
    let calls = [
        call("one", "finish", r#"{"text":"x"}"#),
        call("two", "finish", r#"{"text":"y"}"#),
    ];
    let context = context();
    let results = tools.dispatch_all(&calls, &context).await;
    assert!(matches!(results[0].outcome, ToolOutcome::Success { .. }));
    assert!(matches!(
        results[1].outcome,
        ToolOutcome::Interrupted {
            side_effects_uncertain: false,
            ..
        }
    ));
    // Sticky cancellation also covers subscribers/dispatch starting AFTER cancel.
    timeout(Duration::from_secs(1), context.cancellation.cancelled())
        .await
        .unwrap();
    let results = tools.dispatch_all(&calls, &context).await;
    assert!(results.iter().all(|r| matches!(
        r.outcome,
        ToolOutcome::Interrupted {
            side_effects_uncertain: false,
            ..
        }
    )));
    assert_eq!(executions.load(Ordering::SeqCst), 1);
}

struct PromptGuard(Arc<AtomicUsize>);
impl Drop for PromptGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
struct PendingApproval {
    active: Arc<AtomicUsize>,
    started: Arc<Notify>,
}
impl Confirmation for PendingApproval {
    fn confirm(&self, _: String) -> ToolFuture<Approval> {
        self.active.fetch_add(1, Ordering::SeqCst);
        let guard = PromptGuard(self.active.clone());
        let started = self.started.clone();
        Box::pin(async move {
            let _guard = guard;
            started.notify_one();
            std::future::pending().await
        })
    }
}

#[tokio::test]
async fn cancellation_invalidates_a_pending_confirmation_before_returning() {
    let active = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(Notify::new());
    let mut context = context();
    context.confirmation = Some(Arc::new(PendingApproval {
        active: active.clone(),
        started: started.clone(),
    }));
    let mut tools = ToolRegistry::default();
    tools
        .register::<EchoInput, _, _>(
            "permission",
            "Fake permission wait",
            |_, context| async move {
                assert_eq!(context.confirm("action".into()).await, Approval::Cancelled);
                ToolOutcome::Interrupted {
                    output: Value::Null,
                    reason: "permission wait cancelled; not executed".into(),
                    side_effects_uncertain: false,
                }
            },
        )
        .unwrap();
    let cancel = async {
        started.notified().await;
        context.cancellation.cancel();
    };
    let calls = [call("permission", "permission", r#"{"text":"x"}"#)];
    let (results, ()) = timeout(Duration::from_secs(1), async {
        tokio::join!(tools.dispatch_all(&calls, &context), cancel)
    })
    .await
    .unwrap();
    assert_eq!(active.load(Ordering::SeqCst), 0);
    assert!(matches!(
        results[0].outcome,
        ToolOutcome::Interrupted {
            side_effects_uncertain: false,
            ..
        }
    ));
    assert_eq!(
        context.confirm("abandoned".into()).await,
        Approval::Cancelled
    );
    assert_eq!(active.load(Ordering::SeqCst), 0);
}

#[test]
fn outcomes_serialize_explicit_status_and_structured_output() {
    let success = serde_json::to_value(ToolOutcome::Success {
        output: json!({"stdout":"ok","stderr":"","exit_code":0}),
    })
    .unwrap();
    assert_eq!(success["status"], "success");
    assert_eq!(success["output"]["exit_code"], 0);
    for (outcome, status) in [
        (
            ToolOutcome::Rejected {
                reason: "denied".into(),
            },
            "rejected",
        ),
        (
            ToolOutcome::Error {
                message: "failed".into(),
            },
            "error",
        ),
        (
            ToolOutcome::Interrupted {
                output: json!({"stdout":"partial","exit_code":null}),
                reason: "cancelled".into(),
                side_effects_uncertain: true,
            },
            "interrupted",
        ),
    ] {
        let value = serde_json::to_value(outcome).unwrap();
        assert_eq!(value["status"], status);
        assert!(value.get("is_error").is_none());
    }
}
