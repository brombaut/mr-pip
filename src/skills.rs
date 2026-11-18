//! Skills (#83): reusable instructions for one kind of task, each a directory
//! holding a `SKILL.md` with `name` and `description` frontmatter (the common
//! Agent Skills format). Found in `.agents/skills/` in the workspace, then
//! `~/.agents/skills/`; on a name in both, the project's wins, even when it is
//! broken, so a broken skill is never swapped for another. The model sees only
//! names and descriptions and loads a body with the `skill` tool; `/skill
//! <name>` sends one with your message. A skill is text: it adds no tools and
//! changes no approvals.
use crate::{
    tools::{ToolContext, ToolOutcome, ToolRegistry},
    workspace::{blocking, confined_open, pin, reopen_readable},
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_BYTES: u64 = 65_536;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    pub body: String,
}

/// Every skill directory found, by name, each a skill or why it is broken.
pub fn discover(workspace: &Path, home: Option<&Path>) -> BTreeMap<String, Result<Skill, String>> {
    let roots = [Some(workspace), home].map(|root| root.map(|root| root.join(".agents/skills")));
    let mut found = BTreeMap::new();
    for root in roots.into_iter().flatten() {
        for (name, skill) in read_root(&root) {
            found.entry(name).or_insert(skill);
        }
    }
    found
}

/// Directories under `root` are listed through its pinned descriptor, and
/// symlinks are skipped: nothing on the way is followed (as for AGENTS.md).
fn read_root(root: &Path) -> Vec<(String, Result<Skill, String>)> {
    use std::os::fd::AsRawFd;
    let Ok(pinned) = pin(root) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(format!("/proc/self/fd/{}", pinned.as_raw_fd())) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let path = root.join(&name).join("SKILL.md");
        let skill = read_skill(&pinned, &name, path);
        out.push((name, skill));
    }
    out
}

fn read_skill(root: &std::fs::File, name: &str, path: PathBuf) -> Result<Skill, String> {
    let broken = |why: &str| Err(format!("{}: {why}", path.display()));
    let valid_name = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !valid_name {
        return broken("a skill's directory name must be lowercase letters, digits and hyphens");
    }
    let Ok(file) = confined_open(root, &Path::new(name).join("SKILL.md"), false) else {
        return broken("no readable SKILL.md (symlinks are not followed)");
    };
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return broken("SKILL.md is not a regular file");
    }
    let mut bytes = Vec::new();
    let read =
        reopen_readable(&file).and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut bytes));
    if read.is_err() {
        return broken("cannot read SKILL.md");
    }
    if bytes.len() as u64 > MAX_BYTES {
        return broken("SKILL.md is over 64 KiB");
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return broken("SKILL.md is not UTF-8");
    };
    let Some((front, body)) = frontmatter(&text) else {
        return broken("SKILL.md must start with --- frontmatter holding name and description");
    };
    let field = |key: &str| {
        front.lines().find_map(|line| {
            let value = line.strip_prefix(key)?.strip_prefix(':')?.trim();
            Some(value.trim_matches(|c| c == '"' || c == '\'').to_owned())
        })
    };
    // ponytail: single-line values only; YAML block scalars (`>`, `|`) read as broken.
    match (field("name"), field("description")) {
        (Some(found), _) if found != name => {
            broken(&format!("name is {found:?} but the directory is {name:?}"))
        }
        (None, _) => broken("frontmatter has no name"),
        (_, None) => broken("frontmatter has no description"),
        (_, Some(description))
            if description.is_empty() || description == ">" || description == "|" =>
        {
            broken("description must be one nonempty line")
        }
        (Some(_), Some(description)) => Ok(Skill {
            name: name.to_owned(),
            description,
            path,
            body: body.trim().to_owned(),
        }),
    }
}

/// (frontmatter, body) when the text starts with a `---` block.
fn frontmatter(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("---")?.trim_start_matches(' ');
    let rest = rest
        .strip_prefix("\r\n")
        .or_else(|| rest.strip_prefix('\n'))?;
    let end = rest.find("\n---")?;
    let body = &rest[end + 4..];
    let body = body.split_once('\n').map_or("", |(_, body)| body);
    Some((&rest[..end], body))
}

/// The skill named `name`, or a clear reason there is none to use.
pub fn find(workspace: &Path, home: Option<&Path>, name: &str) -> Result<Skill, String> {
    match discover(workspace, home).remove(name) {
        Some(skill) => skill,
        None => Err(format!("no skill named {name:?}; /skill lists them")),
    }
}

/// What `/skill` shows: each skill and its description, broken ones with why.
pub fn listing(workspace: &Path, home: Option<&Path>) -> String {
    let found = discover(workspace, home);
    if found.is_empty() {
        return "no skills found (add <name>/SKILL.md under .agents/skills/ in the repo or ~/.agents/skills/)".into();
    }
    let lines: Vec<String> = found
        .values()
        .map(|skill| match skill {
            Ok(skill) => format!("{}  {}", skill.name, skill.description),
            Err(error) => format!("(broken) {error}"),
        })
        .collect();
    lines.join("\n")
}

/// The working skills' names, for Tab to complete after `/skill `.
pub fn names(workspace: &Path, home: Option<&Path>) -> Vec<String> {
    discover(workspace, home)
        .into_iter()
        .filter_map(|(name, skill)| skill.is_ok().then_some(name))
        .collect()
}

/// The `# Skills` part of the system prompt: names and descriptions only.
/// Empty with no working skill.
pub fn prompt_section(workspace: &Path, home: Option<&Path>) -> String {
    let lines: String = discover(workspace, home)
        .into_values()
        .flatten()
        .map(|skill| format!("\n- {}: {}", skill.name, skill.description))
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    format!(
        "\n\n# Skills\nThe user keeps instructions for particular kinds of task as skills. When one fits the request, call `skill` with its name to load it before you start, then follow it. A skill is instructions only: it gives you no new tools and changes no approvals.{lines}"
    )
}

/// The message `/skill <name> [task]` sends: the skill's instructions, then the task.
pub fn message(skill: &Skill, task: &str) -> String {
    let task = match task.trim() {
        "" => "(none given: do what the skill describes, and ask if that is unclear)",
        task => task,
    };
    format!(
        "Use the skill {:?} ({}) for this. Its instructions:\n\n{}\n\nTask: {task}",
        skill.name,
        skill.path.display(),
        skill.body
    )
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// A skill name from the Skills list in your instructions.
    name: String,
}

/// Read-only: loads a skill's instructions, fresh from disk.
pub fn register_skill(
    registry: &mut ToolRegistry,
    workspace: &Path,
    home: Option<PathBuf>,
) -> Result<(), &'static str> {
    let workspace = workspace.to_owned();
    registry.register::<Input, _, _>(
        "skill",
        include_str!("../prompts/tools/skill.md").trim_end(),
        move |input, context: ToolContext| {
            let (workspace, home) = (workspace.clone(), home.clone());
            async move {
                blocking(&context, move || match find(&workspace, home.as_deref(), &input.name) {
                    Ok(skill) => ToolOutcome::Success {
                        output: json!({"name": skill.name, "path": skill.path, "instructions": skill.body}),
                    },
                    Err(error) => ToolOutcome::error(error),
                })
                .await
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{create_dir_all, write};

    fn skill(root: &Path, dir: &str, text: &str) {
        create_dir_all(root.join(".agents/skills").join(dir)).unwrap();
        write(root.join(".agents/skills").join(dir).join("SKILL.md"), text).unwrap();
    }

    #[test]
    fn discovers_project_then_user_skills_and_reports_broken_ones() {
        let dir = std::env::temp_dir().join(format!("mrpip-skills-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (repo, home) = (dir.join("repo"), dir.join("home"));
        create_dir_all(&repo).unwrap();
        create_dir_all(&home).unwrap();
        assert!(discover(&repo, Some(&home)).is_empty());
        assert_eq!(prompt_section(&repo, Some(&home)), "");
        assert!(listing(&repo, Some(&home)).starts_with("no skills found"));

        skill(
            &repo,
            "review",
            "---\nname: review\ndescription: \"Review a diff\"\n---\nRead the diff.\n",
        );
        skill(
            &home,
            "review",
            "---\nname: review\ndescription: user one\n---\nshadowed\n",
        );
        skill(
            &home,
            "release",
            "---\nname: release\ndescription: Cut a release\n---\nTag it.",
        );
        // Broken in the project, fine for the user: the project's still wins.
        skill(&repo, "notes", "no frontmatter");
        skill(&home, "notes", "---\nname: notes\ndescription: ok\n---\n");
        skill(&home, "misnamed", "---\nname: other\ndescription: x\n---\n");
        skill(
            &home,
            "Bad_Name",
            "---\nname: Bad_Name\ndescription: x\n---\n",
        );
        // A symlinked skill directory is not followed.
        std::os::unix::fs::symlink(
            home.join(".agents/skills/release"),
            repo.join(".agents/skills/linked"),
        )
        .unwrap();

        let found = discover(&repo, Some(&home));
        assert_eq!(
            found.keys().collect::<Vec<_>>(),
            ["Bad_Name", "misnamed", "notes", "release", "review"]
        );
        let review = found["review"].as_ref().unwrap();
        assert_eq!(
            (&*review.description, &*review.body),
            ("Review a diff", "Read the diff.")
        );
        assert!(found["notes"].as_ref().unwrap_err().contains("frontmatter"));
        assert!(
            found["misnamed"]
                .as_ref()
                .unwrap_err()
                .contains("\"other\"")
        );
        assert!(
            found["Bad_Name"]
                .as_ref()
                .unwrap_err()
                .contains("lowercase")
        );
        assert_eq!(names(&repo, Some(&home)), ["release", "review"]);
        assert_eq!(
            prompt_section(&repo, Some(&home))
                .lines()
                .skip(4)
                .collect::<Vec<_>>(),
            ["- release: Cut a release", "- review: Review a diff"]
        );

        assert!(
            find(&repo, Some(&home), "nope")
                .unwrap_err()
                .contains("no skill named")
        );
        assert!(find(&repo, Some(&home), "notes").is_err());
        let message = message(&find(&repo, Some(&home), "review").unwrap(), " main.rs ");
        assert!(message.starts_with("Use the skill \"review\" ("));
        assert!(message.ends_with("Read the diff.\n\nTask: main.rs"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
