//! `remember(note, scope)`: memory is the instruction files mrpip already
//! loads (#60). A note is appended under `## Notes` in the repo's `AGENTS.md`
//! (`project`) or `~/.agents/AGENTS.md` (`user`, shared with other coding
//! agents, #115), and only after the user says
//! yes to a prompt that names the file. It can only append.
use crate::tools::{ToolContext, ToolOutcome, ToolRegistry};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Scope {
    /// About this repository; shared with everyone who clones it.
    Project,
    /// How the user likes to work in every project.
    User,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// One self-contained sentence or two. For a fact, say how it was verified.
    note: String,
    scope: Scope,
}

pub fn register_remember(
    registry: &mut ToolRegistry,
    home: Option<PathBuf>,
) -> Result<(), &'static str> {
    registry.register::<Input, _, _>(
        "remember",
        include_str!("../prompts/tools/remember.md").trim_end(),
        move |input, context| run(input, home.clone(), context),
    )
}

/// The repo's instruction file: at the git root (the workspace if there is
/// none), `AGENTS.md`, else `CLAUDE.md` if that is the one in use. Symlinks
/// are not written through, as they are not read.
fn project_file(workspace: &Path) -> Result<PathBuf, &'static str> {
    let root = workspace
        .ancestors()
        .find(|dir| dir.join(".git").symlink_metadata().is_ok())
        .unwrap_or(workspace);
    let kind = |name: &str| {
        root.join(name)
            .symlink_metadata()
            .map(|meta| meta.is_file())
    };
    match (kind("AGENTS.md"), kind("CLAUDE.md")) {
        (Ok(true), _) | (Err(_), Err(_) | Ok(false)) => Ok(root.join("AGENTS.md")),
        (_, Ok(true)) => Ok(root.join("CLAUDE.md")),
        _ => Err("the project's AGENTS.md is not a regular file; nothing was saved"),
    }
}

/// `text` with `bullet` added as the last line of its `## Notes` section,
/// which is created at the end if missing.
fn add_note(text: &str, bullet: &str) -> String {
    let mut lines: Vec<&str> = text.trim_end().lines().collect();
    let Some(heading) = lines.iter().position(|line| line.trim_end() == "## Notes") else {
        let gap = if lines.is_empty() { "" } else { "\n\n" };
        return format!("{}{gap}## Notes\n{bullet}\n", text.trim_end());
    };
    let mut end = lines[heading + 1..]
        .iter()
        .position(|line| line.starts_with("# ") || line.starts_with("## "))
        .map_or(lines.len(), |next| heading + 1 + next);
    let after = end < lines.len();
    while lines[end - 1].trim().is_empty() {
        end -= 1;
    }
    lines.insert(end, bullet);
    if after && end == heading + 1 {
        lines.insert(end + 1, "");
    }
    lines.join("\n") + "\n"
}

async fn run(input: Input, home: Option<PathBuf>, context: ToolContext) -> ToolOutcome {
    let note = input.note.split_whitespace().collect::<Vec<_>>().join(" ");
    if note.is_empty() {
        return ToolOutcome::error("note must not be empty");
    }
    let (scope, path) = match input.scope {
        Scope::Project => match project_file(&context.workspace) {
            Ok(path) => ("project", path),
            Err(message) => return ToolOutcome::error(message),
        },
        Scope::User => match home {
            Some(home) => ("user", home.join(".agents/AGENTS.md")),
            None => return ToolOutcome::error("HOME is not set; nothing was saved"),
        },
    };
    let approval = context
        .confirm(format!("remember ({scope} → {}):\n{note}", path.display()))
        .await;
    if let Some(refused) = ToolOutcome::unless_approved(approval, "note") {
        return refused;
    }
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return ToolOutcome::error("cannot read the instruction file; nothing was saved"),
    };
    let bullet = format!("- {}: {note}", crate::session::today());
    // `~/.agents/` may not exist yet; the repo root always does.
    let dir = path.parent().map_or(Ok(()), std::fs::create_dir_all);
    match dir.and_then(|()| std::fs::write(&path, add_note(&text, &bullet))) {
        Ok(()) => ToolOutcome::Success {
            output: json!({"saved_to": path.display().to_string()}),
        },
        Err(_) => ToolOutcome::error("cannot write the instruction file; nothing was saved"),
    }
}

#[cfg(test)]
mod tests {
    use super::add_note;

    #[test]
    fn notes_go_at_the_end_of_the_notes_section() {
        assert_eq!(add_note("", "- a"), "## Notes\n- a\n");
        assert_eq!(
            add_note("# Rules\nBe kind.\n", "- a"),
            "# Rules\nBe kind.\n\n## Notes\n- a\n"
        );
        assert_eq!(add_note("## Notes\n- a\n", "- b"), "## Notes\n- a\n- b\n");
        assert_eq!(
            add_note("## Notes\n- a\n\n## Later\nx\n", "- b"),
            "## Notes\n- a\n- b\n\n## Later\nx\n"
        );
        assert_eq!(
            add_note("## Notes\n## Later\n", "- b"),
            "## Notes\n- b\n\n## Later\n"
        );
    }
}
