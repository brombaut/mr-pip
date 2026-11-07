#![cfg(target_os = "linux")]
//! The terminal prompt itself is covered in tests/bash.rs; here a fake approver
//! records what was shown and can race a change in while "the user decides".
use mr_pip::{
    edit_file::register_edit_file,
    tools::{
        Approval, Cancellation, Confirmation, ToolCall, ToolContext, ToolFuture, ToolOutcome,
        ToolRegistry,
    },
};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "mrpip-edit-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

type During = Box<dyn Fn() + Send + Sync>;
struct Fake {
    answer: Approval,
    shown: Mutex<Vec<String>>,
    during: During,
}
impl Confirmation for Fake {
    fn confirm(&self, action: String) -> ToolFuture<Approval> {
        self.shown.lock().unwrap().push(action);
        (self.during)();
        let answer = self.answer;
        Box::pin(async move { answer })
    }
}

async fn edit_with(
    fixture: &Fixture,
    answer: Option<Approval>,
    during: During,
    path: &str,
    old: &str,
    new: &str,
) -> (ToolOutcome, Vec<String>) {
    let mut registry = ToolRegistry::default();
    register_edit_file(&mut registry, &fixture.0).unwrap();
    let fake = answer.map(|answer| {
        Arc::new(Fake {
            answer,
            shown: Mutex::default(),
            during,
        })
    });
    let context = ToolContext {
        workspace: "/unused-not-authority".into(),
        confirmation: fake.clone().map(|f| f as Arc<dyn Confirmation>),
        cancellation: Cancellation::default(),
    };
    let call = ToolCall {
        call_id: "edit".into(),
        name: "edit_file".into(),
        arguments: json!({"path": path, "old_str": old, "new_str": new}).to_string(),
    };
    let outcome = registry.dispatch(&call, &context).await.outcome;
    let shown = fake.map_or_else(Vec::new, |f| f.shown.lock().unwrap().clone());
    (outcome, shown)
}

async fn edit(fixture: &Fixture, path: &str, old: &str, new: &str) -> (ToolOutcome, Vec<String>) {
    edit_with(
        fixture,
        Some(Approval::Approved),
        Box::new(|| {}),
        path,
        old,
        new,
    )
    .await
}

fn error(outcome: &ToolOutcome) -> &str {
    match outcome {
        ToolOutcome::Error { message } => message,
        other => panic!("expected error: {other:?}"),
    }
}

#[tokio::test]
async fn replaces_the_single_match_after_showing_it_and_keeps_permissions() {
    let fixture = Fixture::new();
    fs::write(fixture.file("a.rs"), "fn main() {\n    old();\n}\n").unwrap();
    fs::set_permissions(fixture.file("a.rs"), fs::Permissions::from_mode(0o751)).unwrap();
    let (outcome, shown) = edit(&fixture, "a.rs", "    old();", "    new();").await;
    assert_eq!(
        outcome,
        ToolOutcome::Success {
            output: json!({"path": "a.rs", "created": false})
        }
    );
    assert_eq!(shown, ["edit_file a.rs:\n-     old();\n+     new();"]);
    assert_eq!(
        fs::read_to_string(fixture.file("a.rs")).unwrap(),
        "fn main() {\n    new();\n}\n"
    );
    let mode = fs::metadata(fixture.file("a.rs"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o7777, 0o751);
    assert_eq!(fixture.names(), ["a.rs"], "no temporary file left behind");
}

#[tokio::test]
async fn approval_shows_a_line_diff_with_unchanged_context() {
    let fixture = Fixture::new();
    fs::write(
        fixture.file("a.rs"),
        "fn a() {\n    one();\n    two();\n}\n",
    )
    .unwrap();
    let (_, shown) = edit(
        &fixture,
        "a.rs",
        "fn a() {\n    one();\n    two();\n}",
        "fn a() {\n    two();\n    three();\n}",
    )
    .await;
    assert_eq!(
        shown,
        ["edit_file a.rs:\n  fn a() {\n-     one();\n      two();\n+     three();\n  }"]
    );
}

#[tokio::test]
async fn zero_or_multiple_matches_change_nothing_and_never_ask() {
    let fixture = Fixture::new();
    fs::write(fixture.file("a.txt"), "x x").unwrap();
    for (old, expected) in [("y", "not found"), ("x", "more than once")] {
        let (outcome, shown) = edit(&fixture, "a.txt", old, "z").await;
        assert!(error(&outcome).contains(expected), "{outcome:?}");
        assert!(shown.is_empty());
    }
    let (outcome, _) = edit(&fixture, "a.txt", "x x", "x x").await;
    assert!(error(&outcome).contains("identical"));
    assert_eq!(fs::read_to_string(fixture.file("a.txt")).unwrap(), "x x");
}

#[tokio::test]
async fn empty_old_str_creates_only_missing_files() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.file("src")).unwrap();
    let (outcome, shown) = edit(&fixture, "src/new.rs", "", "hello\n").await;
    assert_eq!(
        outcome,
        ToolOutcome::Success {
            output: json!({"path": "src/new.rs", "created": true})
        }
    );
    assert_eq!(shown, ["edit_file create src/new.rs:\n+ hello\n+ "]);
    assert_eq!(
        fs::read_to_string(fixture.file("src/new.rs")).unwrap(),
        "hello\n"
    );

    let (outcome, shown) = edit(&fixture, "src/new.rs", "", "clobber").await;
    assert!(error(&outcome).contains("already exists"));
    assert!(shown.is_empty());
    let (outcome, _) = edit(&fixture, "missing.rs", "something", "x").await;
    assert!(error(&outcome).contains("use an empty old_str"));
    let (outcome, _) = edit(&fixture, "no/such/dir.rs", "", "x").await;
    assert!(error(&outcome).contains("parent directory must already exist"));
    assert_eq!(
        fs::read_to_string(fixture.file("src/new.rs")).unwrap(),
        "hello\n"
    );
}

#[tokio::test]
async fn denial_unavailable_and_cancel_change_nothing() {
    let fixture = Fixture::new();
    fs::write(fixture.file("a.txt"), "keep").unwrap();
    for answer in [Some(Approval::Denied), None, Some(Approval::Cancelled)] {
        let (outcome, _) =
            edit_with(&fixture, answer, Box::new(|| {}), "a.txt", "keep", "lost").await;
        assert!(
            matches!(
                outcome,
                ToolOutcome::Rejected { .. }
                    | ToolOutcome::Interrupted {
                        side_effects_uncertain: false,
                        ..
                    }
            ),
            "{answer:?}: {outcome:?}"
        );
        let (outcome, _) = edit_with(&fixture, answer, Box::new(|| {}), "b.txt", "", "new").await;
        assert!(!matches!(outcome, ToolOutcome::Success { .. }));
    }
    assert_eq!(fs::read_to_string(fixture.file("a.txt")).unwrap(), "keep");
    assert_eq!(fixture.names(), ["a.txt"]);
}

#[tokio::test]
async fn changes_made_while_the_user_decides_abort_the_edit() {
    let fixture = Fixture::new();
    fs::write(fixture.file("a.txt"), "one two").unwrap();
    let target = fixture.file("a.txt");
    let racer = Box::new(move || fs::write(&target, "one two three").unwrap());
    let (outcome, _) = edit_with(
        &fixture,
        Some(Approval::Approved),
        racer,
        "a.txt",
        "one",
        "1",
    )
    .await;
    assert!(error(&outcome).contains("changed after it was shown"));
    assert_eq!(
        fs::read_to_string(fixture.file("a.txt")).unwrap(),
        "one two three"
    );

    // A file that appears before an approved create is never clobbered.
    let target = fixture.file("new.txt");
    let racer = Box::new(move || fs::write(&target, "theirs").unwrap());
    let (outcome, _) = edit_with(
        &fixture,
        Some(Approval::Approved),
        racer,
        "new.txt",
        "",
        "mine",
    )
    .await;
    assert!(error(&outcome).contains("may have appeared"));
    assert_eq!(
        fs::read_to_string(fixture.file("new.txt")).unwrap(),
        "theirs"
    );
}

#[tokio::test]
async fn paths_escaping_or_through_symlinks_are_rejected_before_asking() {
    let fixture = Fixture::new();
    let outside = Fixture::new();
    fs::write(outside.file("secret"), "outside").unwrap();
    symlink(outside.file("secret"), fixture.file("link")).unwrap();
    symlink(&outside.0, fixture.file("dirlink")).unwrap();
    for (path, old) in [
        ("link", "outside"),
        ("dirlink/secret", "outside"),
        ("dirlink/new", ""),
        ("link", ""),
        ("../escape", ""),
        ("/etc/passwd", "root"),
        ("./a", ""),
        ("", ""),
    ] {
        let (outcome, shown) = edit(&fixture, path, old, "pwned").await;
        assert!(
            matches!(outcome, ToolOutcome::Error { .. }),
            "{path}: {outcome:?}"
        );
        assert!(shown.is_empty(), "{path}");
    }
    assert_eq!(
        fs::read_to_string(outside.file("secret")).unwrap(),
        "outside"
    );
    assert_eq!(outside.names(), ["secret"]);
}

#[tokio::test]
async fn non_utf8_and_non_regular_files_are_errors() {
    let fixture = Fixture::new();
    fs::write(fixture.file("bin"), [0xff, 0xfe]).unwrap();
    fs::create_dir(fixture.file("dir")).unwrap();
    let (outcome, _) = edit(&fixture, "bin", "x", "y").await;
    assert!(error(&outcome).contains("UTF-8"));
    let (outcome, _) = edit(&fixture, "dir", "x", "y").await;
    assert!(matches!(outcome, ToolOutcome::Error { .. }));
}
