#![cfg(target_os = "linux")]
//! Own test binary: it rewrites PATH for the whole process, so it must not share
//! a process with tests that need rg.
use hey_ben::{
    code_search::register_code_search,
    tools::{Cancellation, ToolCall, ToolContext, ToolOutcome, ToolRegistry},
};

#[tokio::test]
async fn missing_ripgrep_is_a_clear_error() {
    // SAFETY: the only test in this binary; no other thread reads the environment.
    unsafe { std::env::set_var("PATH", "/nonexistent-hey-ben-path") };
    let workspace = std::env::temp_dir().join(format!("hey-ben-no-rg-{}", std::process::id()));
    std::fs::create_dir_all(&workspace).unwrap();
    let mut registry = ToolRegistry::default();
    register_code_search(&mut registry, &workspace).unwrap();
    let context = ToolContext {
        workspace: "/unused-not-authority".into(),
        confirmation: None,
        cancellation: Cancellation::default(),
    };
    let call = ToolCall {
        call_id: "s".into(),
        name: "code_search".into(),
        arguments: r#"{"pattern":"x"}"#.into(),
    };
    let outcome = registry.dispatch(&call, &context).await.outcome;
    let _ = std::fs::remove_dir_all(&workspace);
    match outcome {
        ToolOutcome::Error { message } => {
            assert_eq!(message, "ripgrep (rg) is not installed or not on PATH")
        }
        other => panic!("expected error: {other:?}"),
    }
}
