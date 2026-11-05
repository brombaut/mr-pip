#![cfg(target_os = "linux")]
//! Own test binary with ONE test: it mutates the process environment, which is
//! only sound while no other thread reads it.
use hey_ben::{
    bash::register_bash,
    code_search::register_code_search,
    tools::{
        Approval, Cancellation, Confirmation, ToolCall, ToolContext, ToolFuture, ToolOutcome,
        ToolRegistry,
    },
};
use serde_json::json;
use std::sync::Arc;

struct Yes;
impl Confirmation for Yes {
    fn confirm(&self, _: String) -> ToolFuture<Approval> {
        Box::pin(async { Approval::Approved })
    }
}

async fn call(registry: &ToolRegistry, name: &str, arguments: serde_json::Value) -> ToolOutcome {
    let context = ToolContext {
        workspace: "/unused-not-authority".into(),
        confirmation: Some(Arc::new(Yes)),
        cancellation: Cancellation::default(),
    };
    let call = ToolCall {
        call_id: "e".into(),
        name: name.into(),
        arguments: arguments.to_string(),
    };
    registry.dispatch(&call, &context).await.outcome
}

#[tokio::test(flavor = "current_thread")]
async fn tools_never_see_the_api_key_and_missing_rg_is_a_clear_error() {
    let workspace = std::env::temp_dir().join(format!("hey-ben-env-{}", std::process::id()));
    std::fs::create_dir_all(&workspace).unwrap();
    let mut registry = ToolRegistry::default();
    register_bash(&mut registry, &workspace).unwrap();
    register_code_search(&mut registry, &workspace).unwrap();

    // SAFETY: the only test in this binary, on a current-thread runtime.
    unsafe { std::env::set_var("HEY_BEN_API_KEY", "sk-env-leak-canary") };
    let bash = call(
        &registry,
        "bash",
        json!({"command": "env; echo \"[$HEY_BEN_API_KEY]\""}),
    )
    .await;
    let ToolOutcome::Success { output } = &bash else {
        panic!("expected success: {bash:?}")
    };
    assert!(
        !output.to_string().contains("sk-env-leak-canary"),
        "{output}"
    );
    assert!(output["stdout"].as_str().unwrap().contains("[]"));

    // SAFETY: as above.
    unsafe { std::env::set_var("PATH", "/nonexistent-hey-ben-path") };
    let search = call(&registry, "code_search", json!({"pattern": "x"})).await;
    let _ = std::fs::remove_dir_all(&workspace);
    match search {
        ToolOutcome::Error { message } => {
            assert_eq!(message, "ripgrep (rg) is not installed or not on PATH")
        }
        other => panic!("expected error: {other:?}"),
    }
}
