//! Shared pinned Linux path boundary for read-only workspace tools.
use crate::tools::{ToolContext, ToolOutcome};
use std::{
    fs::File,
    path::{Component, Path},
    sync::Arc,
};

/// Resolve atomically beneath the pinned root. Never fall back to a racy
/// canonicalize/open sequence. O_PATH does not activate devices or block on FIFOs.
#[cfg(target_os = "linux")]
pub(crate) fn confined_open(
    root: &File,
    path: &Path,
    directory: bool,
) -> Result<File, &'static str> {
    use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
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
pub(crate) fn confined_open(
    _root: &File,
    _path: &Path,
    _directory: bool,
) -> Result<File, &'static str> {
    Err("workspace tools require Linux with openat2 support (kernel 5.6+)")
}

/// Reopen a still-live, verified O_PATH descriptor for reading, never the
/// original pathname. The process owns its fd table; /proc must be trusted.
pub(crate) fn reopen_readable(file: &File) -> std::io::Result<File> {
    use std::os::fd::AsRawFd;
    File::open(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

/// Run blocking filesystem work off the runtime and await it (never drop it:
/// cancellation does not abort kernel IO). A result that finishes after
/// cancellation is withheld.
pub(crate) async fn blocking(
    context: &ToolContext,
    work: impl FnOnce() -> ToolOutcome + Send + 'static,
) -> ToolOutcome {
    let outcome = tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| ToolOutcome::error("workspace access failed"));
    if context.cancellation.is_cancelled() {
        ToolOutcome::Interrupted {
            output: serde_json::Value::Null,
            reason: "cancelled; no result returned".into(),
            side_effects_uncertain: false,
        }
    } else {
        outcome
    }
}

/// Raw segments matter: Path::components normalizes internal '.'/empty segments.
pub(crate) fn valid_relative(path: &str) -> bool {
    let parsed = Path::new(path);
    !path.is_empty()
        && !parsed.is_absolute()
        && parsed
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        && !path
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
}

/// Reject symlinks in the workspace AND its ancestors. Do not expose raw errors
/// or canonical filenames. The pinned directory, not per-call context, is authority.
pub(crate) fn pin(workspace: &Path) -> Result<Arc<File>, &'static str> {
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
    Ok(Arc::new(confined_open(&filesystem_root, relative, true)
        .map_err(|_| "cannot open workspace: requires a directory without symlink components and Linux openat2 (kernel 5.6+)")?))
}
