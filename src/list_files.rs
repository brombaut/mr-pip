//! Recursive, read-only listing using the same pinned path boundary as read_file.
#[cfg(target_os = "linux")]
use crate::workspace::{confined_open, valid_relative};
use crate::{
    tools::{Cancellation, ToolContext, ToolOutcome, ToolRegistry},
    workspace::{blocking, pin},
};
use schemars::JsonSchema;
use serde::Deserialize;
#[cfg(target_os = "linux")]
use serde_json::json;
use std::{fs::File, path::Path};

/// Includes skipped symlinks/special files, so those cannot bypass the work bound.
pub const MAX_LIST_ENTRIES: usize = 4096;
/// Maximum serialized success output (including JSON escaping and field names).
pub const MAX_LIST_OUTPUT_BYTES: usize = 65_536;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// Workspace-relative directory; omitted or '.' selects the workspace root.
    #[serde(default = "default_path")]
    path: String,
}
fn default_path() -> String {
    ".".into()
}

#[cfg(target_os = "linux")]
fn list(root: &File, path: &str, cancellation: &Cancellation) -> ToolOutcome {
    use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, openat, statat};
    if path != "." && !valid_relative(path) {
        return ToolOutcome::error(
            "path must be '.' or a nonempty workspace-relative directory without '.' or '..' segments",
        );
    }
    let mut pending = vec![path.to_owned()];
    let mut entries = Vec::new();
    let mut scanned = 0;
    let mut output_bytes = json!({"entries": [], "truncated": false}).to_string().len();
    while let Some(parent) = pending.pop() {
        if cancellation.is_cancelled() {
            break;
        }
        // Always resolve from the pinned workspace, not a pathname or a possibly
        // moved child descriptor. A substituted ancestor symlink fails closed.
        let directory = match confined_open(root, Path::new(&parent), true) {
            Ok(directory) => directory,
            Err(message) => return ToolOutcome::error(message),
        };
        // Acquire a readable descriptor for only this pinned directory. Dir's
        // read_from preserves O_PATH, so explicitly open the fixed name '.';
        // never reopen an untrusted pathname or follow a child symlink here.
        let readable = openat(
            &directory,
            ".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        );
        let mut directory_entries = match readable.and_then(Dir::new) {
            Ok(entries) => entries,
            Err(_) => {
                return ToolOutcome::error(
                    "cannot enumerate workspace directory; no entries returned",
                );
            }
        };
        while let Some(entry) = directory_entries.read() {
            if cancellation.is_cancelled() {
                break;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    return ToolOutcome::error(
                        "cannot enumerate workspace directory; no entries returned",
                    );
                }
            };
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            scanned += 1;
            if scanned > MAX_LIST_ENTRIES {
                return ToolOutcome::error(
                    "list_files exceeds limit of 4096 scanned entries; no entries returned; select a smaller subdirectory",
                );
            }
            // lstat only this immediate child of a verified directory. Never
            // follow links, including when d_type is unknown on the filesystem.
            let metadata = match statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(metadata) => metadata,
                Err(_) => {
                    return ToolOutcome::error(
                        "cannot inspect workspace entry; no entries returned",
                    );
                }
            };
            let kind = FileType::from_raw_mode(metadata.st_mode);
            if !matches!(kind, FileType::Directory | FileType::RegularFile) {
                continue;
            }
            let name = match name.to_str() {
                Ok(name) => name,
                Err(_) => {
                    return ToolOutcome::error(
                        "workspace entry is not valid UTF-8; no entries returned",
                    );
                }
            };
            let child = if parent == "." {
                name.to_owned()
            } else {
                format!("{parent}/{name}")
            };
            // Check the entire path under the original authority, including
            // regular files (a concurrent symlink replacement must never escape).
            let pinned = match confined_open(root, Path::new(&child), kind == FileType::Directory) {
                Ok(pinned) => pinned,
                Err(message) => return ToolOutcome::error(message),
            };
            let metadata = match pinned.metadata() {
                Ok(metadata) => metadata,
                Err(_) => {
                    return ToolOutcome::error(
                        "cannot inspect workspace entry; no entries returned",
                    );
                }
            };
            let displayed = if metadata.is_dir() {
                format!("{child}/")
            } else if metadata.is_file() {
                child.clone()
            } else {
                continue;
            };
            output_bytes += serde_json::to_string(&displayed)
                .expect("string serialization")
                .len()
                + usize::from(!entries.is_empty());
            if output_bytes > MAX_LIST_OUTPUT_BYTES {
                return ToolOutcome::error(
                    "list_files exceeds output limit of 65536 bytes; no entries returned; select a smaller subdirectory",
                );
            }
            // Keep artifact/VCS directories discoverable, but do not let them
            // exhaust a normal root listing. An explicitly selected directory
            // is processed above, so callers can inspect it under the same limits.
            if metadata.is_dir() && !matches!(name, ".git" | "target" | "node_modules" | ".venv") {
                pending.push(child);
            }
            entries.push(displayed);
        }
    }
    // Do not return an arbitrary filesystem-order prefix on overflow: either a
    // complete sorted listing or a sanitized error. No silent truncation.
    entries.sort_unstable();
    ToolOutcome::Success {
        output: json!({"entries": entries, "truncated": false}),
    }
}

#[cfg(not(target_os = "linux"))]
fn list(_root: &File, _path: &str, _cancellation: &Cancellation) -> ToolOutcome {
    ToolOutcome::error("list_files requires Linux with openat2 support (kernel 5.6+)")
}

/// Read-only; does not ask for confirmation. Cancellation is cooperative and
/// awaits blocking IO, just like read_file; stalled kernel IO is not abortable.
pub fn register_list_files(
    registry: &mut ToolRegistry,
    workspace: &Path,
) -> Result<(), &'static str> {
    let root = pin(workspace)?;
    registry.register::<Input, _, _>("list_files",
        "Recursively list workspace-relative regular files and directories (trailing '/'), sorted lexicographically, without confirmation. Optional path defaults to '.' (workspace root); otherwise no absolute paths or '.'/'..' segments. Never follow symlinks; skip symlinks and special files. List .git/, target/, node_modules/ and .venv/ but skip their descendants unless explicitly selected as path. At most 4096 scanned entries and 65536 output bytes; overflow returns an error with no partial entries, so select a smaller subdirectory. No truncation.",
        move |input, context: ToolContext| {
            let root = root.clone();
            async move {
                let cancellation = context.cancellation.clone();
                blocking(&context, move || list(&root, &input.path, &cancellation)).await
            }
        })
}
