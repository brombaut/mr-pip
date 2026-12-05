//! `code_search(pattern, path?, file_type?, case_sensitive?)`: read-only ripgrep
//! over the workspace. No shell: every input is its own argv entry. rg runs with
//! its cwd set to the pinned workspace descriptor, never the workspace pathname.
use crate::{
    tools::{ToolContext, ToolOutcome, ToolRegistry},
    workspace::{confined_open, pin, valid_relative},
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use std::{fs::File, os::fd::AsRawFd, path::Path, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    time::timeout,
};

pub(crate) const TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const MAX_OUTPUT_BYTES: usize = 32 * 1024;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// Rust regex (ripgrep syntax). Escape regex metacharacters for literal text.
    pattern: String,
    /// Workspace-relative file or directory to search; omitted or '.' is the whole workspace.
    #[serde(default)]
    path: Option<String>,
    /// ripgrep file type such as rust, py, js, md (`rg --type-list`).
    #[serde(default)]
    file_type: Option<String>,
    /// Default true. false matches case-insensitively.
    #[serde(default)]
    case_sensitive: Option<bool>,
}

pub fn register_code_search(
    registry: &mut ToolRegistry,
    workspace: &Path,
) -> Result<(), &'static str> {
    let root = pin(workspace)?;
    registry.register::<Input, _, _>(
        "code_search",
        include_str!("../prompts/tools/code_search.md").trim_end(),
        move |input: Input, context: ToolContext| search(root.clone(), input, context),
    )
}

async fn search(root: Arc<File>, input: Input, context: ToolContext) -> ToolOutcome {
    let path = input.path.unwrap_or_else(|| ".".into());
    if path != "." && !valid_relative(&path) {
        return ToolOutcome::error(
            "path must be '.' or a nonempty workspace-relative path without '.' or '..' segments",
        );
    }
    // Fail closed on symlinks/escapes before rg sees the path.
    // ponytail: a component swapped for a symlink after this check is followed by
    // rg (explicit paths are); pass an inherited fd path if that threat matters.
    if let Err(message) = confined_open(&root, Path::new(&path), false) {
        return ToolOutcome::error(message);
    }
    if input.pattern.is_empty() {
        return ToolOutcome::error("pattern must not be empty");
    }
    let mut command = Command::new("rg");
    for name in crate::config::key_env_vars() {
        command.env_remove(name);
    }
    command.args([
        "--no-config",
        "--line-number",
        "--no-heading",
        "--with-filename",
        "--color=never",
        "--max-columns=500",
        "--max-columns-preview",
    ]);
    command.arg(format!("--regexp={}", input.pattern));
    command.arg(if input.case_sensitive.unwrap_or(true) {
        "--case-sensitive"
    } else {
        "--ignore-case"
    });
    if let Some(file_type) = &input.file_type {
        command.arg(format!("--type={file_type}"));
    }
    // The child resolves /proc/self/fd/N in its own (inherited) fd table before exec.
    command.arg("--");
    if path != "." {
        // With no path rg walks its cwd and prints paths without a "./" prefix.
        command.arg(&path);
    }
    command
        .current_dir(format!("/proc/self/fd/{}", root.as_raw_fd()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return ToolOutcome::error("ripgrep (rg) is not installed or not on PATH");
        }
        Err(_) => return ToolOutcome::error("cannot start ripgrep in the workspace"),
    };
    let stdout = tokio::spawn(capture(child.stdout.take().expect("stdout is piped")));
    let stderr = tokio::spawn(capture(child.stderr.take().expect("stderr is piped")));
    let status = tokio::select! {
        status = timeout(TIMEOUT, child.wait()) => match status {
            Ok(Ok(status)) => status,
            Ok(Err(_)) => return ToolOutcome::error("ripgrep failed to run"),
            Err(_) => return ToolOutcome::error("code_search timed out after 30 seconds; narrow the path or pattern"),
        },
        _ = context.cancellation.cancelled() => return ToolOutcome::Interrupted {
            output: json!({}),
            reason: "cancelled".into(),
            side_effects_uncertain: false,
        },
    };
    let (Ok((stdout, truncated)), Ok((stderr, _))) = (stdout.await, stderr.await) else {
        return ToolOutcome::error("cannot read ripgrep output");
    };
    let mut matches = String::from_utf8_lossy(&stdout).into_owned();
    if truncated && let Some(end) = matches.rfind('\n') {
        matches.truncate(end + 1); // drop the cut-off partial line
    }
    let stderr = String::from_utf8_lossy(&stderr).trim().to_owned();
    // rg exits 0 on matches, 1 on none, 2 on errors (possibly with partial matches).
    match status.code() {
        Some(2) if matches.is_empty() => ToolOutcome::error(format!("ripgrep error: {stderr}")),
        Some(0..=2) => {
            let mut output = json!({
                "matches": matches,
                "match_count": matches.lines().count(),
                "truncated": truncated,
            });
            if !stderr.is_empty() {
                output["warnings"] = stderr
                    .chars()
                    .take(MAX_OUTPUT_BYTES)
                    .collect::<String>()
                    .into();
            }
            ToolOutcome::Success { output }
        }
        _ => ToolOutcome::error("ripgrep was terminated"),
    }
}

/// Keep reading past the cap so a chatty command never blocks on a full pipe.
pub(crate) async fn capture(mut reader: impl AsyncRead + Unpin) -> (Vec<u8>, bool) {
    let (mut kept, mut truncated, mut buffer) = (Vec::new(), false, [0; 8192]);
    while let Ok(read @ 1..) = reader.read(&mut buffer).await {
        let room = MAX_OUTPUT_BYTES - kept.len();
        kept.extend_from_slice(&buffer[..read.min(room)]);
        truncated |= read > room;
    }
    (kept, truncated)
}
