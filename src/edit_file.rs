//! `edit_file(path, old_str, new_str)`: replace text that matches exactly once,
//! or create a missing file when `old_str` is empty. Each change is shown and
//! needs approval. The mutation boundary is a single rename (or an exclusive
//! create), so the file is either fully old or fully new, never half written.
use crate::{
    tools::{Approval, ToolContext, ToolOutcome, ToolRegistry},
    workspace::{confined_open, pin, reopen_readable, valid_relative},
};
use rustix::fs::{AtFlags, Mode, OFlags, fchmod, openat, renameat, unlinkat};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::Arc,
};

pub const MAX_EDIT_BYTES: usize = 1 << 20;
const NOT_FOUND: &str = "file not found in workspace";

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// Nonempty workspace-relative path. No absolute paths, '.', '..', or symlinks.
    path: String,
    /// Exact text to replace; it must occur exactly once. Empty creates a NEW file.
    old_str: String,
    /// Replacement text, or the whole content of a new file.
    new_str: String,
}

enum Plan {
    Create,
    /// The exact bytes approved against; the edit aborts if they change.
    Replace {
        before: String,
        mode: u32,
    },
}

pub fn register_edit_file(
    registry: &mut ToolRegistry,
    workspace: &Path,
) -> Result<(), &'static str> {
    let root = pin(workspace)?;
    registry.register::<Input, _, _>(
        "edit_file",
        "Edit a UTF-8 file in the workspace after the user approves the change: replace old_str with new_str, where old_str must occur exactly once (include surrounding lines to make it unique). With an empty old_str, create a new file containing new_str; existing files are never overwritten that way. Parent directories must already exist. Files up to 1048576 bytes. The user may deny a change.",
        move |input: Input, context: ToolContext| edit(root.clone(), input, context),
    )
}

/// Line diff for the approval prompt (#39). Every old line appears once, as
/// `  ` (kept) or `- `, and every new line once, as `  ` or `+ `, so the prompt
/// still shows both exact texts. A trailing newline shows as a final empty line.
fn diff(old: &str, new: &str) -> String {
    fn split(text: &str) -> Vec<&str> {
        if text.is_empty() {
            Vec::new()
        } else {
            text.split('\n').collect()
        }
    }
    let (a, b) = (split(old), split(new));
    let mut lines = Vec::new();
    // ponytail: O(n·m) LCS table; past 1M cells, show all-removed then all-added.
    if a.len() * b.len() > 1_000_000 {
        lines.extend(a.iter().map(|line| format!("- {line}")));
        lines.extend(b.iter().map(|line| format!("+ {line}")));
    } else {
        // common[i][j]: longest common subsequence of a[i..] and b[j..].
        let mut common = vec![vec![0u32; b.len() + 1]; a.len() + 1];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                common[i][j] = if a[i] == b[j] {
                    common[i + 1][j + 1] + 1
                } else {
                    common[i + 1][j].max(common[i][j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                lines.push(format!("  {}", a[i]));
                (i, j) = (i + 1, j + 1);
            } else if j == b.len() || (i < a.len() && common[i + 1][j] >= common[i][j + 1]) {
                lines.push(format!("- {}", a[i]));
                i += 1;
            } else {
                lines.push(format!("+ {}", b[j]));
                j += 1;
            }
        }
    }
    lines.join("\n")
}

async fn edit(root: Arc<File>, input: Input, context: ToolContext) -> ToolOutcome {
    let input = Arc::new(input);
    let (r, i) = (root.clone(), input.clone());
    let plan = match tokio::task::spawn_blocking(move || prepare(&r, &i)).await {
        Ok(Ok(plan)) => plan,
        Ok(Err(message)) => return error(message),
        Err(_) => return error("cannot read workspace file"),
    };
    let action = match plan {
        Plan::Create => format!(
            "edit_file create {}:\n{}",
            input.path,
            diff("", &input.new_str)
        ),
        Plan::Replace { .. } => format!(
            "edit_file {}:\n{}",
            input.path,
            diff(&input.old_str, &input.new_str)
        ),
    };
    match context.confirm(action).await {
        Approval::Approved => {}
        Approval::Denied => {
            return ToolOutcome::Rejected {
                reason: "the user denied this edit; the file was not changed".into(),
            };
        }
        Approval::Unavailable => {
            return ToolOutcome::Rejected {
                reason: "no confirmation available; the file was not changed".into(),
            };
        }
        Approval::Cancelled => return ToolOutcome::not_executed(),
    }
    // Always awaited: the result reports what actually happened on disk, even if
    // cancellation arrives while the (short, local) write runs.
    let created = matches!(plan, Plan::Create);
    let path = input.path.clone();
    match tokio::task::spawn_blocking(move || apply(&root, &input, plan)).await {
        Ok(Ok(())) => ToolOutcome::Success {
            output: json!({"path": path, "created": created}),
        },
        Ok(Err(message)) => error(message),
        Err(_) => ToolOutcome::Interrupted {
            output: json!({"path": path}),
            reason: "edit task failed; the file may or may not have changed".into(),
            side_effects_uncertain: true,
        },
    }
}

fn error(message: &str) -> ToolOutcome {
    ToolOutcome::Error {
        message: message.into(),
    }
}

/// Validate everything before asking, so the user only approves edits that apply.
fn prepare(root: &File, input: &Input) -> Result<Plan, &'static str> {
    if !valid_relative(&input.path) {
        return Err(
            "path must be a nonempty workspace-relative file path without '.' or '..' segments",
        );
    }
    if input.old_str == input.new_str {
        return Err("old_str and new_str are identical; nothing to change");
    }
    match confined_open(root, Path::new(&input.path), false) {
        Err(NOT_FOUND) if input.old_str.is_empty() => {
            if input.new_str.len() > MAX_EDIT_BYTES {
                return Err("new file would exceed 1048576 bytes; not created");
            }
            parent(root, &input.path)?;
            Ok(Plan::Create)
        }
        Err(NOT_FOUND) => Err("file not found; to create a new file use an empty old_str"),
        Err(message) => Err(message),
        Ok(_) if input.old_str.is_empty() => {
            Err("file already exists; supply an old_str that matches exactly once to edit it")
        }
        Ok(file) => {
            let (before, mode) = read_text(&file)?;
            match before.matches(input.old_str.as_str()).count() {
                0 => Err("old_str not found in the file; no change made"),
                1 if before.len() - input.old_str.len() + input.new_str.len() > MAX_EDIT_BYTES => {
                    Err("edited file would exceed 1048576 bytes; no change made")
                }
                1 => Ok(Plan::Replace { before, mode }),
                _ => Err(
                    "old_str matches more than once; include more surrounding text so it matches exactly once",
                ),
            }
        }
    }
}

fn read_text(file: &File) -> Result<(String, u32), &'static str> {
    let metadata = match file.metadata() {
        Ok(metadata) if metadata.is_file() => metadata,
        _ => return Err("path is not a regular file"),
    };
    let mut bytes = Vec::new();
    reopen_readable(file)
        .and_then(|file| file.take(MAX_EDIT_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(|_| "cannot read workspace file")?;
    if bytes.len() > MAX_EDIT_BYTES {
        return Err("file exceeds edit_file limit of 1048576 bytes; no change made");
    }
    let text = String::from_utf8(bytes).map_err(|_| "file is not valid UTF-8; no change made")?;
    Ok((text, metadata.permissions().mode() & 0o7777))
}

/// The pinned parent directory (no symlinks anywhere) and the final component.
fn parent<'a>(root: &File, path: &'a str) -> Result<(File, &'a str), &'static str> {
    let (directory, name) = path.rsplit_once('/').unwrap_or((".", path));
    let directory = confined_open(root, Path::new(directory), true)
        .map_err(|_| "parent directory must already exist in the workspace, without symlinks")?;
    Ok((directory, name))
}

fn apply(root: &File, input: &Input, plan: Plan) -> Result<(), &'static str> {
    let (directory, name) = parent(root, &input.path)?;
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    match plan {
        Plan::Create => {
            // EXCL: never clobber a file (or follow a symlink) that appeared since approval.
            let file = openat(&directory, name, flags, Mode::from_raw_mode(0o666)).map_err(
                |_| "cannot create file; it may have appeared since approval; nothing was changed",
            )?;
            write_all(file.into(), &input.new_str).map_err(|_| {
                let _ = unlinkat(&directory, name, AtFlags::empty());
                "cannot write new file; nothing was created"
            })
        }
        Plan::Replace { before, mode } => {
            let current = confined_open(root, Path::new(&input.path), false)?;
            if read_text(&current)?.0 != before {
                return Err("file changed after it was shown for approval; not edited");
            }
            // ponytail: a writer racing between this check and the rename is lost;
            // only a lock-respecting editor protocol could close that window.
            let after = before.replacen(&input.old_str, &input.new_str, 1);
            let temporary = format!(".{name}.mrpip-{}.tmp", std::process::id());
            let staged = openat(
                &directory,
                temporary.as_str(),
                flags,
                Mode::from_raw_mode(0o600),
            )
            .map_err(|_| "cannot stage edit next to the file; not edited")
            .and_then(|file| {
                fchmod(&file, Mode::from_raw_mode(mode))
                    .map_err(|_| "cannot stage edit next to the file; not edited")?;
                write_all(file.into(), &after).map_err(|_| "cannot write edit; not edited")
            })
            .and_then(|()| {
                renameat(&directory, temporary.as_str(), &directory, name)
                    .map_err(|_| "cannot replace the file; not edited")
            });
            if staged.is_err() {
                let _ = unlinkat(&directory, temporary.as_str(), AtFlags::empty());
            }
            staged
        }
    }
}

fn write_all(mut file: File, text: &str) -> std::io::Result<()> {
    file.write_all(text.as_bytes())?;
    file.sync_all()
}
