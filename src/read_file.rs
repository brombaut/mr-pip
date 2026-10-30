//! A single read-only capability, not a general filesystem abstraction.
use crate::tools::{ToolContext, ToolOutcome, ToolRegistry};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use std::{
    fs::File,
    io::Read,
    path::{Component, Path},
    sync::Arc,
};

pub const MAX_READ_BYTES: usize = 65_536;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// Nonempty workspace-relative path. No absolute paths, '..', or symlinks.
    path: String,
}

/// The selected directory is pinned at registration, not reopened from a path
/// on each call. Linux openat2 resolves the entire lookup under that descriptor
/// atomically; canonicalize-then-open would leave a symlink substitution race.
#[cfg(target_os = "linux")]
fn confined_open(root: &File, path: &Path, directory: bool) -> Result<File, &'static str> {
    use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
    // O_PATH does not activate devices or block opening a FIFO. Verify the
    // pinned inode's type before acquiring a readable descriptor below.
    let mut flags = OFlags::PATH | OFlags::CLOEXEC;
    if directory {
        flags |= OFlags::DIRECTORY;
    }
    openat2(
        root,
        path,
        flags,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )
    .map(File::from)
    .map_err(|error| match error {
        rustix::io::Errno::NOENT => "file not found in workspace",
        _ => "cannot open file: requires an accessible workspace path without symlinks",
    })
}

#[cfg(not(target_os = "linux"))]
fn confined_open(_root: &File, _path: &Path, _directory: bool) -> Result<File, &'static str> {
    Err("read_file requires Linux with openat2 support (kernel 5.6+)")
}

fn error(message: &str) -> ToolOutcome {
    ToolOutcome::Error {
        message: message.into(),
    }
}

fn read(root: &File, path: &str) -> ToolOutcome {
    let path = Path::new(path);
    // Check raw segments too: Path::components normalizes internal '.' and empty
    // segments. Neither is needed for this deliberately narrow tool contract.
    if path.as_os_str().is_empty()
        || path.is_absolute()
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
        || path
            .to_str()
            .is_none_or(|s| s.split('/').any(|p| p.is_empty() || p == "." || p == ".."))
    {
        return error(
            "path must be a nonempty workspace-relative file path without '.' or '..' segments",
        );
    }
    let file = match confined_open(root, path, false) {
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
    let absolute = if workspace.is_absolute() {
        workspace.to_owned()
    } else {
        std::env::current_dir()
            .map_err(|_| "cannot resolve workspace")?
            .join(workspace)
    };
    if absolute
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        return Err("workspace must not contain '..' segments");
    }
    let filesystem_root = File::open("/").map_err(|_| "cannot open workspace root")?;
    let relative = absolute
        .strip_prefix("/")
        .map_err(|_| "invalid workspace")?;
    let relative = if relative.as_os_str().is_empty() {
        Path::new(".")
    } else {
        relative
    };
    let root = Arc::new(confined_open(&filesystem_root, relative, true)
        .map_err(|_| "cannot open workspace: requires a directory without symlink components and Linux openat2 (kernel 5.6+)")?);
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
