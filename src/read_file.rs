//! A single read-only capability, not a general filesystem abstraction.
use crate::{
    tools::{ToolContext, ToolOutcome, ToolRegistry},
    workspace::{confined_open, pin, valid_relative},
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use std::{fs::File, io::Read, path::Path};

pub const MAX_READ_BYTES: usize = 65_536;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// Nonempty workspace-relative path. No absolute paths, '..', or symlinks.
    path: String,
}

fn error(message: &str) -> ToolOutcome {
    ToolOutcome::Error {
        message: message.into(),
    }
}

fn read(root: &File, path: &str) -> ToolOutcome {
    if !valid_relative(path) {
        return error(
            "path must be a nonempty workspace-relative file path without '.' or '..' segments",
        );
    }
    let file = match confined_open(root, Path::new(path), false) {
        Ok(file) => file,
        Err(message) => return error(message),
    };
    let metadata = match file.metadata() {
        Ok(metadata) if metadata.is_file() => metadata,
        _ => return error("path is not a readable regular file"),
    };
    if metadata.len() > MAX_READ_BYTES as u64 {
        return error("file exceeds read_file limit of 65536 bytes; no content returned");
    }
    // Reopen only this still-live, verified regular-file descriptor, never the
    // original pathname. The process owns its fd table; /proc must be trusted.
    #[cfg(target_os = "linux")]
    let file = {
        use std::os::fd::AsRawFd;
        match File::open(format!("/proc/self/fd/{}", file.as_raw_fd())) {
            Ok(readable) => readable,
            Err(_) => return error("cannot read workspace file"),
        }
    };
    let mut bytes = Vec::new();
    // Bound the actual read too: metadata can become stale while a file grows.
    if file
        .take((MAX_READ_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return error("cannot read workspace file");
    }
    if bytes.len() > MAX_READ_BYTES {
        return error("file exceeds read_file limit of 65536 bytes; no content returned");
    }
    match String::from_utf8(bytes) {
        Ok(content) => ToolOutcome::Success {
            output: json!({"content": content, "truncated": false}),
        },
        Err(_) => error("file is not valid UTF-8; no content returned"),
    }
}

/// Reject symlinks in the configured workspace itself AND all its ancestors.
/// No raw OS errors or canonical filenames are exposed to the model/caller.
/// No fallback to racy canonicalize/open if openat2 is unavailable or blocked.
pub fn register_read_file(
    registry: &mut ToolRegistry,
    workspace: &Path,
) -> Result<(), &'static str> {
    let root = pin(workspace)?;
    registry.register::<Input, _, _>("read_file",
        "Read a UTF-8 regular file inside the configured workspace, without confirmation. Supply a nonempty relative path, no '.'/'..' or symlinks. Maximum 65536 bytes; larger/non-UTF-8 files return an error, never partial content.",
        move |input, context: ToolContext| {
            let root = root.clone();
            async move {
                // Await bounded blocking IO rather than blocking Tokio or dropping
                // an active read. Cancellation does not promise kernel IO abort.
                let outcome = tokio::task::spawn_blocking(move || read(&root, &input.path)).await
                    .unwrap_or_else(|_| error("workspace read failed"));
                if context.cancellation.is_cancelled() {
                    ToolOutcome::Interrupted { output: serde_json::Value::Null,
                        reason: "read cancelled; no content returned".into(), side_effects_uncertain: false }
                } else { outcome }
            }
        })
}
