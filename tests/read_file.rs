#![cfg(target_os = "linux")]
use mr_pip::{
    read_file::{DEFAULT_READ_BYTES, MAX_FILE_BYTES, MAX_READ_BYTES, register_read_file},
    tools::{Cancellation, ToolCall, ToolContext, ToolOutcome, ToolRegistry},
};
use serde_json::json;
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
        let base = if std::path::Path::new("/tmp/opencode").is_dir() {
            PathBuf::from("/tmp/opencode")
        } else {
            std::env::temp_dir()
        };
        let path = base.join(format!(
            "mrpip-read-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn registry(&self) -> ToolRegistry {
        let mut registry = ToolRegistry::default();
        register_read_file(&mut registry, &self.0).unwrap();
        registry
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn context() -> ToolContext {
    // The registered fd, not mutable per-call configuration, defines authority.
    ToolContext {
        workspace: "/unused-not-authority".into(),
        confirmation: None,
        cancellation: Cancellation::default(),
    }
}
async fn dispatch(registry: &ToolRegistry, path: &str) -> ToolOutcome {
    call(registry, json!({"path": path})).await
}
async fn call(registry: &ToolRegistry, arguments: serde_json::Value) -> ToolOutcome {
    registry
        .dispatch(
            &ToolCall {
                call_id: "read".into(),
                name: "read_file".into(),
                arguments: arguments.to_string(),
            },
            &context(),
        )
        .await
        .outcome
}
fn assert_error(outcome: ToolOutcome, expected: &str) {
    let ToolOutcome::Error { message } = outcome else {
        panic!("expected error: {outcome:?}")
    };
    assert!(message.contains(expected), "{message}");
    for secret in [
        "outside-private",
        "sensitive-marker",
        "/tmp/",
        "secret-target",
    ] {
        assert!(!message.contains(secret), "leaked {secret}");
    }
}

#[tokio::test]
async fn reads_utf8_empty_and_exact_limit_without_confirmation() {
    let f = Fixture::new();
    fs::create_dir(f.0.join("nested")).unwrap();
    let registry = f.registry();
    for (path, content) in [
        ("nested/unicode.txt", "héllo 🦀".to_owned()),
        ("empty", String::new()),
        ("limit", "x".repeat(DEFAULT_READ_BYTES)),
    ] {
        fs::write(f.0.join(path), &content).unwrap();
        assert_eq!(
            dispatch(&registry, path).await,
            ToolOutcome::Success {
                output: json!({"content": content, "truncated": false})
            }
        );
    }
    assert_eq!(
        registry
            .definitions()
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>(),
        ["read_file"]
    );
}

#[tokio::test]
async fn long_files_come_in_sections_that_add_up_to_the_file() {
    let f = Fixture::new();
    let registry = f.registry();
    let read = async |arguments| match call(&registry, arguments).await {
        ToolOutcome::Success { output } => output,
        outcome => panic!("{outcome:?}"),
    };
    // Over the 64 KiB that used to be refused, without a newline at the end.
    let lines: Vec<String> = (1..=9000).map(|n| format!("línea {n}")).collect();
    let text = lines.join("\n");
    assert!(text.len() > MAX_READ_BYTES);
    fs::write(f.0.join("long"), &text).unwrap();
    let (mut joined, mut next) = (String::new(), json!(1));
    while !next.is_null() {
        let part = read(json!({"path": "long", "start_line": next})).await;
        let content = part["content"].as_str().unwrap();
        assert!(content.len() <= DEFAULT_READ_BYTES);
        assert_eq!(part["start_line"], next);
        assert_eq!(part["total_lines"], 9000);
        assert_eq!(part["truncated"], !part["next_start_line"].is_null());
        joined += content;
        next = part["next_start_line"].clone();
    }
    assert_eq!(joined, text);

    assert_eq!(
        read(json!({"path": "long", "start_line": 41, "max_lines": 2})).await,
        json!({"content": "línea 41\nlínea 42\n", "truncated": true, "start_line": 41,
            "end_line": 42, "total_lines": 9000, "next_start_line": 43})
    );
    // Asking for more gets more, up to the larger cap.
    let more = read(json!({"path": "long", "max_lines": 9000})).await;
    let size = more["content"].as_str().unwrap().len();
    assert!(size > DEFAULT_READ_BYTES && size <= MAX_READ_BYTES);

    for (arguments, expected) in [
        (json!({"path": "long", "start_line": 9001}), "9000 lines"),
        (json!({"path": "long", "start_line": 0}), "at least 1"),
        (json!({"path": "long", "max_lines": 0}), "at least 1"),
    ] {
        assert_error(call(&registry, arguments).await, expected);
    }

    // A line over the cap is cut between characters, and reading gets past it.
    fs::write(
        f.0.join("min.js"),
        format!("x{}\nend\n", "é".repeat(DEFAULT_READ_BYTES)),
    )
    .unwrap();
    let cut = read(json!({"path": "min.js"})).await;
    assert_eq!(
        cut["content"].as_str().unwrap().len(),
        DEFAULT_READ_BYTES - 1
    );
    assert_eq!(
        (&cut["truncated"], &cut["next_start_line"]),
        (&json!(true), &json!(2))
    );
    assert!(cut["note"].as_str().unwrap().contains("line 1 is longer"));
}

#[tokio::test]
async fn rejects_missing_invalid_paths_nonfiles_binary_and_oversize_without_leaks() {
    let f = Fixture::new();
    fs::create_dir(f.0.join("dir")).unwrap();
    fs::write(f.0.join("binary"), [0xff]).unwrap();
    fs::write(f.0.join("large"), vec![b'x'; MAX_FILE_BYTES + 1]).unwrap();
    rustix::fs::mknodat(
        rustix::fs::CWD,
        f.0.join("pipe"),
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        0,
    )
    .unwrap();
    let registry = f.registry();
    for path in [
        "",
        ".",
        "..",
        "../outside-private",
        "dir/../../outside-private",
        "/outside-private/secret-target",
        "dir/../binary",
        "dir/./file",
        "dir//file",
    ] {
        assert_error(dispatch(&registry, path).await, "path must");
    }
    assert_error(
        dispatch(&registry, "missing-sensitive-marker").await,
        "not found",
    );
    for path in ["dir", "pipe"] {
        assert_error(dispatch(&registry, path).await, "regular file");
    }
    assert_error(dispatch(&registry, "binary").await, "UTF-8");
    assert_error(dispatch(&registry, "large").await, "16777216");
    assert_error(
        dispatch(&registry, "nul\0sensitive-marker").await,
        "cannot open",
    );
}

#[tokio::test]
async fn unreadable_file_returns_sanitized_error_when_permissions_are_enforced() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let path = f.0.join("outside-private");
    fs::write(&path, "sensitive-marker").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    // Root/CAP_DAC_OVERRIDE may bypass mode bits; do not pretend otherwise.
    if fs::File::open(&path).is_err() {
        assert_error(
            dispatch(&f.registry(), "outside-private").await,
            "cannot read",
        );
    }
}

#[tokio::test]
async fn rejects_all_symlinks_and_workspace_symlink_components() {
    let f = Fixture::new();
    let outside = Fixture::new();
    fs::write(outside.0.join("secret-target"), "sensitive-marker").unwrap();
    fs::write(f.0.join("inside"), "allowed").unwrap();
    symlink(outside.0.join("secret-target"), f.0.join("file-link")).unwrap();
    symlink(&outside.0, f.0.join("parent-link")).unwrap();
    symlink("inside", f.0.join("internal-link")).unwrap();
    symlink("missing", f.0.join("dangling")).unwrap();
    symlink("loop", f.0.join("loop")).unwrap();
    let registry = f.registry();
    for path in [
        "file-link",
        "parent-link/secret-target",
        "internal-link",
        "dangling",
        "loop",
    ] {
        assert_error(dispatch(&registry, path).await, "cannot open");
    }
    for workspace in [
        f.0.join("parent-link"),
        f.0.join("parent-link/subdir"),
        f.0.join("inside"),
        f.0.join("missing"),
        f.0.join("../outside-private"),
    ] {
        let message = register_read_file(&mut ToolRegistry::default(), &workspace).unwrap_err();
        assert!(!message.contains("outside-private"));
        assert!(!message.contains("secret-target"));
    }
}

#[tokio::test]
async fn concurrent_symlink_substitution_never_reads_outside() {
    use std::sync::{Arc, atomic::AtomicBool};
    let f = Fixture::new();
    let outside = Fixture::new();
    fs::write(outside.0.join("secret-target"), "sensitive-marker").unwrap();
    let registry = f.registry();
    let stop = Arc::new(AtomicBool::new(false));
    let running = stop.clone();
    let link = f.0.join("changing");
    let target = outside.0.join("secret-target");
    let writer = std::thread::spawn(move || {
        while !running.load(Ordering::Relaxed) {
            fs::write(&link, "inside").unwrap();
            fs::remove_file(&link).unwrap();
            symlink(&target, &link).unwrap();
            fs::remove_file(&link).unwrap();
        }
    });
    for _ in 0..300 {
        match dispatch(&registry, "changing").await {
            ToolOutcome::Success { output } => {
                // Concurrent truncate/write may yield an empty file, not a snapshot.
                assert!([json!("inside"), json!("")].contains(&output["content"]));
            }
            outcome => assert_error(outcome, "file"),
        }
    }
    stop.store(true, Ordering::Relaxed);
    writer.join().unwrap();
}

#[tokio::test]
async fn pinned_root_and_replaced_parent_never_follow_new_symlinks() {
    let f = Fixture::new();
    let outside = Fixture::new();
    fs::create_dir(f.0.join("workspace")).unwrap();
    fs::write(f.0.join("workspace/file"), "original").unwrap();
    fs::write(outside.0.join("file"), "sensitive-marker").unwrap();
    let mut registry = ToolRegistry::default();
    register_read_file(&mut registry, &f.0.join("workspace")).unwrap();
    fs::rename(f.0.join("workspace"), f.0.join("pinned")).unwrap();
    symlink(&outside.0, f.0.join("workspace")).unwrap();
    assert_eq!(
        dispatch(&registry, "file").await,
        ToolOutcome::Success {
            output: json!({"content":"original", "truncated":false})
        }
    );
    fs::create_dir(f.0.join("pinned/parent")).unwrap();
    fs::write(f.0.join("pinned/parent/file"), "original").unwrap();
    fs::rename(f.0.join("pinned/parent"), f.0.join("old-parent")).unwrap();
    symlink(&outside.0, f.0.join("pinned/parent")).unwrap();
    assert_error(dispatch(&registry, "parent/file").await, "cannot open");
}
