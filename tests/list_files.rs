#![cfg(target_os = "linux")]
use mr_pip::{
    list_files::{MAX_LIST_ENTRIES, MAX_LIST_OUTPUT_BYTES, register_list_files},
    tools::{Cancellation, ToolCall, ToolContext, ToolOutcome, ToolRegistry},
};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::{
        ffi::OsStringExt,
        fs::{PermissionsExt, symlink},
    },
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
            "mrpip-list-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn registry(&self) -> ToolRegistry {
        let mut registry = ToolRegistry::default();
        register_list_files(&mut registry, &self.0).unwrap();
        registry
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn context() -> ToolContext {
    ToolContext {
        workspace: "/unused-not-authority".into(),
        confirmation: None,
        cancellation: Cancellation::default(),
    }
}
async fn dispatch(registry: &ToolRegistry, input: Value) -> ToolOutcome {
    registry
        .dispatch(
            &ToolCall {
                call_id: "list".into(),
                name: "list_files".into(),
                arguments: input.to_string(),
            },
            &context(),
        )
        .await
        .outcome
}
fn success(entries: &[&str]) -> ToolOutcome {
    ToolOutcome::Success {
        output: json!({"entries": entries, "truncated": false}),
    }
}
fn assert_error(outcome: ToolOutcome, expected: &str) {
    let ToolOutcome::Error { message } = outcome else {
        panic!("expected error: {outcome:?}")
    };
    assert!(message.contains(expected), "{message}");
    for private in [
        "outside-private",
        "secret-target",
        "sensitive-marker",
        "/tmp/",
    ] {
        assert!(!message.contains(private), "leaked {private}");
    }
}

#[tokio::test]
async fn recursive_root_default_subdirectory_sorted_directory_markers_without_confirmation() {
    let f = Fixture::new();
    fs::create_dir_all(f.0.join("z-dir/deep/empty")).unwrap();
    fs::create_dir(f.0.join("a-dir")).unwrap();
    for name in [
        "z-dir/deep/ü.txt",
        "z-dir/file",
        "z-dir.txt",
        "z-file",
        "a-file",
        ".hidden",
        "a-dir/quoted\"\n",
    ] {
        fs::write(f.0.join(name), "synthetic").unwrap();
    }
    let registry = f.registry();
    let expected = success(&[
        ".hidden",
        "a-dir/",
        "a-dir/quoted\"\n",
        "a-file",
        "z-dir.txt",
        "z-dir/",
        "z-dir/deep/",
        "z-dir/deep/empty/",
        "z-dir/deep/ü.txt",
        "z-dir/file",
        "z-file",
    ]);
    for _ in 0..3 {
        assert_eq!(dispatch(&registry, json!({})).await, expected);
        assert_eq!(dispatch(&registry, json!({"path":"."})).await, expected);
    }
    assert_eq!(
        dispatch(&registry, json!({"path":"z-dir/deep"})).await,
        success(&["z-dir/deep/empty/", "z-dir/deep/ü.txt"])
    );
    assert_eq!(
        dispatch(&registry, json!({"path":"z-dir/deep/empty"})).await,
        success(&[])
    );
    let definition = registry.definitions().next().unwrap();
    assert_eq!(
        definition.input_schema["properties"]["path"]["default"],
        "."
    );
    assert!(
        definition
            .input_schema
            .get("required")
            .is_none_or(|r| r.as_array().unwrap().is_empty())
    );
}

#[tokio::test]
async fn rejects_traversal_absolute_unsupported_missing_non_directory_and_invalid_input() {
    let f = Fixture::new();
    fs::write(f.0.join("file"), "synthetic").unwrap();
    let registry = f.registry();
    for path in [
        "",
        "..",
        "../outside-private",
        "a/../../outside-private",
        "/outside-private/secret-target",
        "a/./b",
        "a//b",
        "a/../b",
        "./file",
        "file/",
        "//file",
    ] {
        assert_error(
            dispatch(&registry, json!({"path": path})).await,
            "path must",
        );
    }
    assert_error(
        dispatch(&registry, json!({"path":"missing-sensitive-marker"})).await,
        "not found",
    );
    for path in ["file", "file/child", "nul\0sensitive-marker"] {
        assert_error(
            dispatch(&registry, json!({"path":path})).await,
            "cannot open",
        );
    }
    for input in [
        json!({"path":null}),
        json!({"path":12}),
        json!({"outside-private":"secret-target"}),
    ] {
        assert_error(dispatch(&registry, input).await, "invalid tool input");
    }
}

#[tokio::test]
async fn skips_external_internal_dangling_cycle_symlinks_and_special_files() {
    let f = Fixture::new();
    let outside = Fixture::new();
    fs::write(outside.0.join("secret-target"), "sensitive-marker").unwrap();
    fs::create_dir(f.0.join("nested")).unwrap();
    fs::write(f.0.join("nested/allowed"), "synthetic").unwrap();
    symlink(&outside.0, f.0.join("escape")).unwrap();
    symlink(outside.0.join("secret-target"), f.0.join("external-file")).unwrap();
    symlink("nested", f.0.join("internal")).unwrap();
    symlink("missing", f.0.join("dangling")).unwrap();
    symlink("..", f.0.join("nested/cycle")).unwrap();
    symlink("loop", f.0.join("loop")).unwrap();
    rustix::fs::mknodat(
        rustix::fs::CWD,
        f.0.join("pipe"),
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        0,
    )
    .unwrap();
    let registry = f.registry();
    assert_eq!(
        dispatch(&registry, json!({})).await,
        success(&["nested/", "nested/allowed"])
    );
    for path in [
        "escape",
        "escape/secret-target",
        "external-file",
        "internal",
        "dangling",
        "nested/cycle",
        "loop",
        "pipe",
    ] {
        assert_error(
            dispatch(&registry, json!({"path":path})).await,
            "cannot open",
        );
    }
    for path in [
        f.0.join("escape"),
        f.0.join("escape/subdir"),
        f.0.join("pipe"),
        f.0.join("missing"),
        f.0.join("../outside-private"),
    ] {
        let message = register_list_files(&mut ToolRegistry::default(), &path).unwrap_err();
        assert!(!message.contains("secret-target"));
        assert!(!message.contains("outside-private"));
    }
}

#[tokio::test]
async fn unreadable_directory_and_invalid_utf8_return_sanitized_errors_not_partial_entries() {
    let f = Fixture::new();
    fs::create_dir(f.0.join("outside-private")).unwrap();
    fs::write(
        f.0.join("outside-private/secret-target"),
        "sensitive-marker",
    )
    .unwrap();
    fs::set_permissions(
        f.0.join("outside-private"),
        fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    // Root/CAP_DAC_OVERRIDE bypasses mode bits; do not claim a permission failure.
    if fs::read_dir(f.0.join("outside-private")).is_err() {
        assert_error(dispatch(&f.registry(), json!({})).await, "cannot enumerate");
        assert_error(
            dispatch(&f.registry(), json!({"path":"outside-private"})).await,
            "cannot enumerate",
        );
    }
    fs::set_permissions(
        f.0.join("outside-private"),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    fs::write(
        f.0.join(std::ffi::OsString::from_vec(vec![0xff])),
        "synthetic",
    )
    .unwrap();
    assert_error(dispatch(&f.registry(), json!({})).await, "UTF-8");
}

#[tokio::test]
async fn entry_limits_include_skipped_links_and_return_no_arbitrary_prefix() {
    let f = Fixture::new();
    for i in 0..MAX_LIST_ENTRIES {
        symlink("missing", f.0.join(format!("l{i:04}"))).unwrap();
    }
    let registry = f.registry();
    assert_eq!(dispatch(&registry, json!({})).await, success(&[]));
    fs::write(f.0.join("extra"), "synthetic").unwrap();
    let first = dispatch(&registry, json!({})).await;
    assert_error(first.clone(), "4096");
    assert_eq!(dispatch(&registry, json!({})).await, first);
}

#[tokio::test]
async fn artifact_directories_remain_discoverable_without_exhausting_root_listing() {
    let f = Fixture::new();
    fs::create_dir_all(f.0.join("src/.config")).unwrap();
    fs::write(f.0.join("src/.config/source"), "synthetic").unwrap();
    for name in [".git", "target", "node_modules", ".venv"] {
        fs::create_dir(f.0.join(name)).unwrap();
        fs::write(f.0.join(name).join("artifact"), "synthetic").unwrap();
    }
    for i in 0..MAX_LIST_ENTRIES {
        fs::write(f.0.join(format!("target/{i:04}")), "").unwrap();
    }
    fs::create_dir_all(f.0.join("src/target")).unwrap();
    fs::write(f.0.join("src/target/artifact"), "synthetic").unwrap();
    let registry = f.registry();
    let expected = success(&[
        ".git/",
        ".venv/",
        "node_modules/",
        "src/",
        "src/.config/",
        "src/.config/source",
        "src/target/",
        "target/",
    ]);
    assert_eq!(dispatch(&registry, json!({})).await, expected);
    assert_eq!(dispatch(&registry, json!({"path":"."})).await, expected);
    assert_error(dispatch(&registry, json!({"path":"target"})).await, "4096");
    for name in [".git", "node_modules", ".venv", "src/target"] {
        let expected = format!("{name}/artifact");
        assert_eq!(
            dispatch(&registry, json!({"path":name})).await,
            success(&[&expected])
        );
    }
}

#[tokio::test]
async fn selecting_artifact_directory_only_exempts_the_selected_directory() {
    for name in [".git", "target", "node_modules", ".venv"] {
        let f = Fixture::new();
        let nested = format!("{name}/{name}");
        let file = format!("{nested}/file");
        fs::create_dir_all(f.0.join(&nested)).unwrap();
        fs::write(f.0.join(&file), "synthetic").unwrap();
        let registry = f.registry();
        assert_eq!(
            dispatch(&registry, json!({})).await,
            success(&[&format!("{name}/")])
        );
        assert_eq!(
            dispatch(&registry, json!({"path":name})).await,
            success(&[&format!("{nested}/")])
        );
        assert_eq!(
            dispatch(&registry, json!({"path":nested})).await,
            success(&[&file])
        );
    }
}

#[tokio::test]
async fn exact_entry_limit_and_json_escaped_output_byte_limit() {
    let f = Fixture::new();
    for i in 0..MAX_LIST_ENTRIES {
        fs::write(f.0.join(format!("{i:04}")), "").unwrap();
    }
    let registry = f.registry();
    let ToolOutcome::Success { output } = dispatch(&registry, json!({})).await else {
        panic!("at-limit listing failed")
    };
    assert_eq!(
        output["entries"].as_array().unwrap().len(),
        MAX_LIST_ENTRIES
    );
    assert!(output.to_string().len() <= MAX_LIST_OUTPUT_BYTES);
    fs::write(f.0.join("extra"), "").unwrap();
    assert_error(dispatch(&registry, json!({})).await, "4096");

    let f = Fixture::new();
    // Control characters take six JSON bytes each; raw UTF-8 byte counting is unsafe.
    for i in 0..45 {
        fs::write(f.0.join(format!("{i:04}{}", "\u{1}".repeat(250))), "").unwrap();
    }
    let registry = f.registry();
    assert_error(dispatch(&registry, json!({})).await, "65536");
}

#[tokio::test]
async fn pinned_workspace_and_replaced_parent_do_not_retarget_authority() {
    let f = Fixture::new();
    let outside = Fixture::new();
    fs::create_dir_all(f.0.join("workspace/nested")).unwrap();
    fs::write(f.0.join("workspace/nested/allowed"), "synthetic").unwrap();
    fs::write(outside.0.join("secret-target"), "sensitive-marker").unwrap();
    let mut registry = ToolRegistry::default();
    register_list_files(&mut registry, &f.0.join("workspace")).unwrap();
    fs::rename(f.0.join("workspace"), f.0.join("pinned")).unwrap();
    symlink(&outside.0, f.0.join("workspace")).unwrap();
    assert_eq!(
        dispatch(&registry, json!({})).await,
        success(&["nested/", "nested/allowed"])
    );
    fs::rename(f.0.join("pinned/nested"), f.0.join("old-parent")).unwrap();
    symlink(&outside.0, f.0.join("pinned/nested")).unwrap();
    assert_eq!(dispatch(&registry, json!({})).await, success(&[]));
    assert_error(
        dispatch(&registry, json!({"path":"nested"})).await,
        "cannot open",
    );
}

#[tokio::test]
async fn concurrent_directory_symlink_substitution_never_enumerates_external_names() {
    use std::sync::{Arc, atomic::AtomicBool};
    let f = Fixture::new();
    let outside = Fixture::new();
    fs::create_dir(f.0.join("changing")).unwrap();
    fs::write(f.0.join("changing/allowed"), "synthetic").unwrap();
    fs::write(outside.0.join("secret-target"), "sensitive-marker").unwrap();
    let registry = f.registry();
    let stop = Arc::new(AtomicBool::new(false));
    let running = stop.clone();
    let changing = f.0.join("changing");
    let parked = f.0.join("parked");
    let target = outside.0.clone();
    let writer = std::thread::spawn(move || {
        while !running.load(Ordering::Relaxed) {
            fs::rename(&changing, &parked).unwrap();
            symlink(&target, &changing).unwrap();
            fs::remove_file(&changing).unwrap();
            fs::rename(&parked, &changing).unwrap();
        }
    });
    for _ in 0..300 {
        let outcome = dispatch(&registry, json!({})).await;
        match outcome {
            ToolOutcome::Success { output } => {
                assert!(!output.to_string().contains("secret-target"));
                assert!(output["entries"].as_array().unwrap().iter().all(|entry| {
                    ["changing/", "changing/allowed", "parked/", "parked/allowed"]
                        .contains(&entry.as_str().unwrap())
                }));
            }
            outcome => assert_error(outcome, "workspace"),
        }
    }
    stop.store(true, Ordering::Relaxed);
    writer.join().unwrap();
}

#[tokio::test]
async fn cancelled_listing_is_read_only_and_not_executed() {
    let f = Fixture::new();
    let registry = f.registry();
    let context = context();
    context.cancellation.cancel();
    let result = registry
        .dispatch(
            &ToolCall {
                call_id: "cancelled".into(),
                name: "list_files".into(),
                arguments: "{}".into(),
            },
            &context,
        )
        .await;
    assert_eq!(result.call_id, "cancelled");
    assert!(matches!(
        result.outcome,
        ToolOutcome::Interrupted {
            side_effects_uncertain: false,
            ..
        }
    ));
}
