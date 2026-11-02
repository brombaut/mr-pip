#![cfg(target_os = "linux")]
use hey_ben::{
    code_search::register_code_search,
    tools::{Cancellation, ToolCall, ToolContext, ToolOutcome, ToolRegistry},
};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::symlink,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "hey-ben-search-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn write(&self, name: &str, text: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    async fn search(&self, input: Value) -> ToolOutcome {
        let mut registry = ToolRegistry::default();
        register_code_search(&mut registry, &self.0).unwrap();
        let context = ToolContext {
            workspace: "/unused-not-authority".into(),
            confirmation: None,
            cancellation: Cancellation::default(),
        };
        let call = ToolCall {
            call_id: "s".into(),
            name: "code_search".into(),
            arguments: input.to_string(),
        };
        registry.dispatch(&call, &context).await.outcome
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sorted(outcome: &ToolOutcome) -> Vec<&str> {
    let ToolOutcome::Success { output } = outcome else {
        panic!("expected success: {outcome:?}")
    };
    let mut lines: Vec<_> = output["matches"].as_str().unwrap().lines().collect();
    lines.sort();
    assert_eq!(output["match_count"], lines.len());
    lines
}

fn error(outcome: &ToolOutcome) -> &str {
    match outcome {
        ToolOutcome::Error { message } => message,
        other => panic!("expected error: {other:?}"),
    }
}

#[tokio::test]
async fn finds_matches_with_relative_paths_and_options() {
    let f = Fixture::new();
    f.write("src/a.rs", "fn Alpha() {}\nfn beta() {}\n");
    f.write("notes.md", "alpha notes\n");
    f.write(".hidden/x.rs", "fn alpha() {}\n");
    assert_eq!(
        sorted(&f.search(json!({"pattern": "alpha"})).await),
        ["notes.md:1:alpha notes"]
    );
    assert_eq!(
        sorted(
            &f.search(json!({"pattern": "alpha", "case_sensitive": false}))
                .await
        ),
        ["notes.md:1:alpha notes", "src/a.rs:1:fn Alpha() {}"]
    );
    let typed = json!({"pattern": "(?i)alpha", "file_type": "rust"});
    assert_eq!(sorted(&f.search(typed).await), ["src/a.rs:1:fn Alpha() {}"]);
    let scoped = json!({"pattern": "fn", "path": "src/a.rs"});
    assert_eq!(
        sorted(&f.search(scoped).await),
        ["src/a.rs:1:fn Alpha() {}", "src/a.rs:2:fn beta() {}"]
    );
    // A pattern that looks like a flag is still just a pattern.
    f.write("flags.txt", "--files\n");
    assert_eq!(
        sorted(&f.search(json!({"pattern": "--files"})).await),
        ["flags.txt:1:--files"]
    );
}

#[tokio::test]
async fn no_match_is_success_and_bad_input_is_a_recoverable_error() {
    let f = Fixture::new();
    f.write("a.txt", "hello\n");
    let outcome = f.search(json!({"pattern": "absent"})).await;
    assert_eq!(
        outcome,
        ToolOutcome::Success {
            output: json!({"matches": "", "match_count": 0, "truncated": false})
        }
    );
    assert!(error(&f.search(json!({"pattern": "("})).await).contains("regex"));
    assert!(error(&f.search(json!({"pattern": "x", "file_type": "nope"})).await).contains("nope"));
    assert!(error(&f.search(json!({"pattern": ""})).await).contains("empty"));
    assert!(
        error(&f.search(json!({"pattern": "x", "path": "missing"})).await).contains("not found")
    );
}

#[tokio::test]
async fn escapes_and_symlinks_are_rejected_and_not_followed() {
    let f = Fixture::new();
    let outside = Fixture::new();
    outside.write("secret.txt", "needle\n");
    symlink(&outside.0, f.0.join("dirlink")).unwrap();
    symlink(outside.0.join("secret.txt"), f.0.join("filelink")).unwrap();
    for path in [
        "dirlink",
        "filelink",
        "dirlink/secret.txt",
        "../x",
        "/etc",
        "./a",
    ] {
        let outcome = f.search(json!({"pattern": "needle", "path": path})).await;
        assert!(
            matches!(outcome, ToolOutcome::Error { .. }),
            "{path}: {outcome:?}"
        );
    }
    // Walking the workspace never follows the links either.
    f.write("a.txt", "no secret here\n");
    assert!(sorted(&f.search(json!({"pattern": "needle"})).await).is_empty());
}

#[tokio::test]
async fn output_is_capped_at_whole_lines() {
    let f = Fixture::new();
    f.write("big.txt", &"match this line\n".repeat(5000));
    let ToolOutcome::Success { output } = f.search(json!({"pattern": "match"})).await else {
        panic!()
    };
    assert_eq!(output["truncated"], true);
    let text = output["matches"].as_str().unwrap();
    assert!(text.len() <= 32 * 1024 && text.ends_with('\n'));
    assert!(
        text.lines()
            .all(|l| l.starts_with("big.txt:") && l.ends_with(":match this line"))
    );
}
