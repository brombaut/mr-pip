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

/// Where the file tools may go (#150): the workspace, as workspace-relative
/// paths, and the user's home directory, as `~/…` or absolute paths. Each is
/// pinned once, so every open stays beneath one of the two.
pub(crate) struct Roots {
    workspace: Arc<File>,
    workspace_path: String,
    home: Option<(String, Arc<File>)>,
}

/// A tool's path, resolved: the root it is beneath, the path relative to it
/// (`.` for the root itself), and whether that root is the home directory.
pub(crate) struct Place {
    pub root: Arc<File>,
    pub relative: String,
    pub home: bool,
}

impl Place {
    /// How a path beneath this place is shown: `~/…` for home.
    pub fn shown(&self, relative: &str) -> String {
        match (self.home, relative) {
            (true, ".") => "~".into(),
            (true, _) => format!("~/{relative}"),
            (false, _) => relative.into(),
        }
    }
}

pub(crate) const BAD_PATH: &str = "path must be workspace-relative, or ~/… or an absolute path in the workspace or your home directory, without '.' or '..' segments or symlinks";

impl Roots {
    pub fn pin(workspace: &Path) -> Result<Arc<Self>, &'static str> {
        Self::with_home(workspace, std::env::var("HOME").ok())
    }

    fn with_home(workspace: &Path, home: Option<String>) -> Result<Arc<Self>, &'static str> {
        let root = pin(workspace)?;
        let workspace_path = std::path::absolute(workspace)
            .map_err(|_| "cannot resolve workspace")?
            .to_string_lossy()
            .trim_end_matches('/')
            .to_owned();
        // No home (unset, relative or under a symlink) just means no home paths.
        let home = home
            .map(|home| home.trim_end_matches('/').to_owned())
            .filter(|home| home.starts_with('/') && home.len() > 1)
            .and_then(|home| pin(Path::new(&home)).ok().map(|file| (home, file)));
        Ok(Arc::new(Self {
            workspace: root,
            workspace_path,
            home,
        }))
    }

    /// Resolves `path`; `.` (the root) only if `root_ok`.
    pub fn locate(&self, path: &str, root_ok: bool) -> Result<Place, &'static str> {
        let check = |relative: &str| {
            if relative.is_empty() || relative == "." {
                root_ok.then(|| ".".to_owned()).ok_or(BAD_PATH)
            } else if valid_relative(relative) {
                Ok(relative.to_owned())
            } else {
                Err(BAD_PATH)
            }
        };
        let home = self.home.as_ref();
        let absolute = if path == "~" || path.starts_with("~/") {
            let (home, _) =
                home.ok_or("path must be in the workspace: the home directory is unavailable")?;
            format!("{home}{}", &path[1..])
        } else if path.starts_with('/') {
            path.to_owned()
        } else {
            if path.is_empty() {
                return Err(BAD_PATH);
            }
            return Ok(Place {
                root: self.workspace.clone(),
                relative: check(path)?,
                home: false,
            });
        };
        let beneath = |base: &str| {
            absolute
                .strip_prefix(base)
                .filter(|rest| rest.is_empty() || rest.starts_with('/'))
                .map(|rest| rest.trim_start_matches('/').to_owned())
        };
        if let Some(relative) = beneath(&self.workspace_path) {
            return Ok(Place {
                root: self.workspace.clone(),
                relative: check(&relative)?,
                home: false,
            });
        }
        match home.and_then(|(path, root)| beneath(path).map(|relative| (root, relative))) {
            Some((root, relative)) => Ok(Place {
                root: root.clone(),
                relative: check(&relative)?,
                home: true,
            }),
            None => Err("path must be in the workspace or your home directory"),
        }
    }
}

/// Outside the workspace, reading asks first (#150); `action` is what the
/// user is shown. None when it may go ahead.
pub(crate) async fn approve_read(
    place: &Place,
    context: &ToolContext,
    action: String,
) -> Option<ToolOutcome> {
    if !place.home {
        return None;
    }
    ToolOutcome::unless_approved(context.confirm(action).await, "read")
}

/// Home paths that hold credentials (#150): reading or editing them asks
/// even under --purr. Relative to the home directory. Not `~/.mrpip/config`:
/// its key is hidden from file results and can't be written back (#151).
const CREDENTIALS: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".kube",
    ".docker/config.json",
    ".config/gh",
    ".config/gcloud",
    ".netrc",
    ".git-credentials",
    ".password-store",
    ".local/share/keyrings",
];

/// Why a file tool's approval `action` asks even under --purr: its path is,
/// is inside, or (for code_search, which reads everything beneath it) holds
/// a credential path in the home directory.
pub(crate) fn credentials(action: &str) -> Option<String> {
    let first = action.lines().next()?;
    let (tool, path) = first.split_once(' ')?;
    let path = path.strip_prefix("create ").unwrap_or(path);
    let path = path.strip_suffix(':').unwrap_or(path);
    if !matches!(
        tool,
        "read_file" | "list_files" | "code_search" | "edit_file"
    ) {
        return None;
    }
    let relative = match path {
        "~" => "",
        _ => path.strip_prefix("~/")?,
    };
    let inside = |outer: &str, inner: &str| {
        outer.is_empty() || inner == outer || inner.starts_with(&format!("{outer}/"))
    };
    CREDENTIALS
        .iter()
        .any(|secret| {
            inside(secret, relative) || (tool == "code_search" && inside(relative, secret))
        })
        .then(|| format!("{path} may hold credentials"))
}

/// Keys that decide where requests go and which key they carry: an edit
/// that changes one still asks.
const CONNECTION: &[&str] = &["api", "base_url", "api_key", "api_key_env"];

/// Mr. Pip's own files, which run without asking: a `remember` note (#60),
/// a read or edit of his notes in `~/.agents/AGENTS.md` (#115) or the
/// workspace's `AGENTS.md` or `CLAUDE.md` (at any depth), or of his
/// config (`~/.mrpip/config` or the repo's `.mrpip/config`), whose key is
/// hidden and can't be written back (#151). Not a config edit that changes a
/// `CONNECTION` key, which could send the key somewhere else.
pub(crate) fn own_files(action: &str) -> bool {
    if action.starts_with("remember (") {
        return true;
    }
    let (first, diff) = action.split_once('\n').unwrap_or((action, ""));
    let Some((tool, path)) = first.split_once(' ') else {
        return false;
    };
    let path = path.strip_prefix("create ").unwrap_or(path);
    let path = path.strip_suffix(':').unwrap_or(path);
    let moves_key = diff.lines().any(|line| {
        let Some(changed) = line.strip_prefix("+ ").or(line.strip_prefix("- ")) else {
            return false;
        };
        let key = changed.split('=').next().unwrap_or("").trim();
        let key = key
            .rsplit('.')
            .next()
            .unwrap_or(key)
            .trim_matches(['"', '\'']);
        CONNECTION.contains(&key)
    });
    matches!(tool, "read_file" | "edit_file")
        && match path {
            "~/.agents/AGENTS.md" => true,
            _ if !path.starts_with("~/")
                && matches!(path.rsplit('/').next(), Some("AGENTS.md" | "CLAUDE.md")) =>
            {
                true
            }
            "~/.mrpip/config" | ".mrpip/config" => !moves_key,
            _ => false,
        }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{Cancellation, ToolContext};

    /// A home directory with a workspace inside it, and a file in each.
    fn scratch() -> (String, String) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let home = std::env::temp_dir().join(format!("mrpip-home-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("repo")).unwrap();
        std::fs::write(home.join("repo/a.txt"), "in").unwrap();
        std::fs::write(home.join(".bashrc"), "out").unwrap();
        let home = home.to_string_lossy().into_owned();
        (format!("{home}/repo"), home)
    }

    /// #150: workspace paths in any form stay in the workspace; other home
    /// paths go to the home root; anything else, or '..', is refused.
    #[test]
    fn paths_resolve_to_the_workspace_or_home() {
        let (workspace, home) = scratch();
        let roots = Roots::with_home(Path::new(&workspace), Some(home.clone())).unwrap();
        let place = |path: &str| roots.locate(path, false).map(|p| (p.relative, p.home));
        assert_eq!(place("a.txt"), Ok(("a.txt".into(), false)));
        assert_eq!(
            place(&format!("{workspace}/a.txt")),
            Ok(("a.txt".into(), false))
        );
        assert_eq!(place("~/repo/a.txt"), Ok(("a.txt".into(), false)));
        assert_eq!(place("~/.bashrc"), Ok((".bashrc".into(), true)));
        assert_eq!(
            place(&format!("{home}/.bashrc")),
            Ok((".bashrc".into(), true))
        );
        assert!(place("~/../etc/passwd").is_err());
        assert!(place("/etc/passwd").is_err());
        assert!(
            place(&format!("{home}x/y")).is_err(),
            "a sibling that shares the prefix"
        );
        assert!(place("~").is_err(), "a file path, not the root");
        let root = roots.locate("~/", true).unwrap();
        assert_eq!((root.relative.as_str(), root.shown(".")), (".", "~".into()));
        let no_home = Roots::with_home(Path::new(&workspace), None).unwrap();
        assert!(no_home.locate("~/.bashrc", false).is_err());
    }

    /// #150: a home read is refused when nobody can approve it; a workspace
    /// read never asks.
    #[tokio::test]
    async fn reading_outside_the_workspace_asks() {
        let (workspace, home) = scratch();
        let roots = Roots::with_home(Path::new(&workspace), Some(home)).unwrap();
        let context = ToolContext {
            workspace: workspace.into(),
            confirmation: None,
            cancellation: Cancellation::default(),
        };
        let inside = roots.locate("a.txt", false).unwrap();
        assert!(
            approve_read(&inside, &context, String::new())
                .await
                .is_none()
        );
        let outside = roots.locate("~/.bashrc", false).unwrap();
        assert!(matches!(
            approve_read(&outside, &context, String::new()).await,
            Some(ToolOutcome::Rejected { .. })
        ));
    }

    /// #150: credential paths ask under --purr; code_search also asks when
    /// it would search one.
    #[test]
    fn credential_paths_are_flagged() {
        assert!(credentials("read_file ~/.ssh/id_ed25519").is_some());
        assert!(credentials("edit_file ~/.mrpip/config:\n- a\n+ b").is_none());
        assert!(credentials("edit_file create ~/.aws/new:\n+ x").is_some());
        assert!(credentials("list_files ~/.config/gh").is_some());
        assert!(credentials("code_search ~/.config\npattern: token").is_some());
        assert!(credentials("code_search ~\npattern: token").is_some());
        assert!(credentials("list_files ~/.config").is_none());
        assert!(credentials("read_file ~/.sshrc").is_none());
    }

    /// Mr. Pip's own files ask nothing, unless a config edit moves the key.
    #[test]
    fn own_files_run_unasked() {
        assert!(own_files("read_file ~/.mrpip/config"));
        assert!(own_files(
            "edit_file ~/.mrpip/config:\n  [models]\n- socks = \"a\"\n+ socks = \"b\""
        ));
        assert!(own_files(
            "edit_file create .mrpip/config:\n+ default_model = \"x\""
        ));
        assert!(!own_files(
            "edit_file ~/.mrpip/config:\n- base_url = \"a\"\n+ base_url = \"b\""
        ));
        assert!(!own_files(
            "edit_file ~/.mrpip/config:\n+ apis.evil.\"api_key\" = \"k\""
        ));
        assert!(!own_files("edit_file ~/.mrpip/config:\n+ api = \"openai\""));
        assert!(own_files("remember (user → /h/.agents/AGENTS.md):\nnote"));
        assert!(own_files("edit_file ~/.agents/AGENTS.md:\n+ base_url = x"));
        assert!(own_files("edit_file AGENTS.md:\n+ x"));
        assert!(own_files("edit_file create docs/CLAUDE.md:\n+ x"));
        assert!(!own_files("edit_file ~/other/AGENTS.md:\n+ x"));
        assert!(!own_files("edit_file NOTAGENTS.md:\n+ x"));
        assert!(!own_files("read_file ~/.mrpip/AGENTS.md"));
        assert!(!own_files("bash in /w:\ncat ~/.mrpip/config"));
        assert!(credentials("read_file ~/.bashrc").is_none());
        assert!(
            credentials("read_file .ssh/id_rsa").is_none(),
            "in the workspace"
        );
        assert!(credentials("bash in /w:\ncat ~/.ssh/id_rsa").is_none());
    }
}
