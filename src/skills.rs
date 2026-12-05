//! Skills (#83): reusable instructions for one kind of task, each a directory
//! holding a `SKILL.md` with `name` and `description` frontmatter (the common
//! Agent Skills format). Found in `.agents/skills/` in the workspace, then
//! `~/.agents/skills/`; on a name in both, the project's wins, even when it is
//! broken, so a broken skill is never swapped for another. The model sees only
//! names and descriptions and loads a body with the `skill` tool; `/skill
//! <name>` sends one with your message. A skill is text: it adds no tools and
//! changes no approvals.
use crate::{
    read_file::{MAX_READ_BYTES, read},
    tools::{ToolContext, ToolOutcome, ToolRegistry},
    workspace::{blocking, confined_open, pin, reopen_readable, valid_relative},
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
    // The spec's name: 1-64 of a-z, 0-9 and single inner hyphens.
    let valid_name = name.len() <= 64
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        });
    if !valid_name {
        return broken(
            "a skill's directory name must be lowercase letters, digits and single hyphens, not at either end",
        );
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
    let (found, description) = match (field(front, "name"), field(front, "description")) {
        (Ok(found), Ok(description)) => (found, description),
        (Err(why), _) | (_, Err(why)) => return broken(&why),
    };
    match (found, description) {
        (None, _) => broken("frontmatter has no name"),
        (Some(found), _) if found != name => {
            broken(&format!("name is {found:?} but the directory is {name:?}"))
        }
        (_, None) => broken("frontmatter has no description"),
        (_, Some(description)) if description.is_empty() || description.chars().count() > 1024 => {
            broken("description must be 1 to 1024 characters")
        }
        // One line for the listings and the system prompt.
        (_, Some(description)) => Ok(Skill {
            name: name.to_owned(),
            description: description.split_whitespace().collect::<Vec<_>>().join(" "),
            path,
            body: body.trim().to_owned(),
        }),
    }
}

/// The top-level string `key` in YAML frontmatter: plain, quoted or a `|`/`>`
/// block, over several lines. Err on an unclosed quote.
// ponytail: the scalar forms skills use, not YAML; anchors, tags, flow
// collections and block chomping are not read. A YAML crate if one bites.
fn field(front: &str, key: &str) -> Result<Option<String>, String> {
    let mut lines = front.lines().skip_while(|line| {
        !line
            .strip_prefix(key)
            .is_some_and(|rest| rest.starts_with(':'))
    });
    let Some(line) = lines.next() else {
        return Ok(None);
    };
    let first = line[key.len() + 1..].trim();
    let more: Vec<&str> = lines
        .take_while(|line| line.trim().is_empty() || line.starts_with([' ', '\t']))
        .collect();
    let value = match first.chars().next() {
        Some(block @ ('|' | '>')) => {
            let indent = more
                .iter()
                .filter(|line| !line.trim().is_empty())
                .map(|line| line.len() - line.trim_start().len())
                .min()
                .unwrap_or(0);
            let body = more.iter().map(|line| line.get(indent..).unwrap_or(""));
            if block == '|' {
                body.collect::<Vec<_>>().join("\n").trim().to_owned()
            } else {
                fold(body)
            }
        }
        Some(quote @ ('"' | '\'')) => unquote(&fold(std::iter::once(first).chain(more)), quote)
            .ok_or(format!("{key} has an unclosed {quote}"))?,
        _ => fold(
            std::iter::once(first)
                .chain(more)
                .map(|line| line.split_once(" #").map_or(line, |(value, _)| value)),
        ),
    };
    Ok(Some(value))
}

/// YAML line folding: lines join with a space, a blank line is a newline.
fn fold<'a>(lines: impl Iterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for line in lines.map(str::trim) {
        if line.is_empty() {
            out.push('\n');
        } else {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push(' ');
            }
            out.push_str(line);
        }
    }
    out.trim().to_owned()
}

/// The text of a quoted scalar: `''` in single quotes, backslash escapes in
/// double. None when the closing quote is missing.
fn unquote(text: &str, quote: char) -> Option<String> {
    let mut chars = text.strip_prefix(quote)?.chars().peekable();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '\'' if quote == '\'' && chars.peek() == Some(&'\'') => {
                chars.next();
                out.push('\'');
            }
            '\\' if quote == '"' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                other => out.push(other),
            },
            c if c == quote => return Some(out),
            c => out.push(c),
        }
    }
    None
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
        "Use the skill {:?} ({}) for this. Load files it mentions with the skill tool's `file`. Its instructions:\n\n{}\n\nTask: {task}",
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
    /// A file in the skill's folder that its instructions mention, relative
    /// to that folder (e.g. `references/guide.md`). Omit to load the
    /// instructions themselves.
    file: Option<String>,
}

/// A file inside the skill's folder, through the same checks as `read_file`.
fn read_resource(skill: &Skill, file: &str) -> ToolOutcome {
    if !valid_relative(file) {
        return ToolOutcome::error(
            "file must be a path inside the skill's folder, without '.' or '..' segments",
        );
    }
    let Some(root) = skill.path.parent().and_then(Path::parent) else {
        return ToolOutcome::error("cannot find the skill's folder");
    };
    match pin(root) {
        // Whole, unlike `read_file`: the skill tool has no line ranges.
        Ok(root) => match read(&root, &format!("{}/{file}", skill.name), MAX_READ_BYTES) {
            Ok(content) => ToolOutcome::Success {
                output: json!({"content": content, "truncated": false}),
            },
            Err(message) => ToolOutcome::error(message),
        },
        Err(error) => ToolOutcome::error(error),
    }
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
                blocking(&context, move || {
                    match (find(&workspace, home.as_deref(), &input.name), input.file) {
                        (Ok(skill), Some(file)) => read_resource(&skill, &file),
                        (Ok(skill), None) => ToolOutcome::Success {
                            output: json!({"name": skill.name, "path": skill.path, "instructions": skill.body}),
                        },
                        (Err(error), _) => ToolOutcome::error(error),
                    }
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

        // Files in the skill's folder load through the tool; nothing outside it.
        let review = find(&repo, Some(&home), "review").unwrap();
        create_dir_all(repo.join(".agents/skills/review/references")).unwrap();
        write(
            repo.join(".agents/skills/review/references/guide.md"),
            "be kind",
        )
        .unwrap();
        write(repo.join(".agents/skills/secret.txt"), "no").unwrap();
        let content = |outcome: ToolOutcome| match outcome {
            ToolOutcome::Success { output } => Ok(output["content"].as_str().unwrap().to_owned()),
            _ => Err(()),
        };
        assert_eq!(
            content(read_resource(&review, "references/guide.md")),
            Ok("be kind".into())
        );
        assert!(content(read_resource(&review, "../secret.txt")).is_err());
        assert!(content(read_resource(&review, "/etc/passwd")).is_err());
        assert!(content(read_resource(&review, "missing.md")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_the_frontmatter_forms_skills_use() {
        let front = "name: x\ndescription: >\n  Folded over\n  two lines.\n\n  Then a paragraph.\nliteral: |\n  a\n   b\nplain: one\n  two # comment\ndouble: \"say \\\"hi\\\"\n  there\"\nsingle: 'it''s'\nopen: \"oops\nmetadata:\n  description: nested\n";
        let get = |key| field(front, key);
        assert_eq!(
            get("description"),
            Ok(Some("Folded over two lines.\nThen a paragraph.".into()))
        );
        assert_eq!(get("literal"), Ok(Some("a\n b".into())));
        assert_eq!(get("plain"), Ok(Some("one two".into())));
        assert_eq!(get("double"), Ok(Some("say \"hi\" there".into())));
        assert_eq!(get("single"), Ok(Some("it's".into())));
        assert!(get("open").is_err());
        assert_eq!(get("missing"), Ok(None));
        // `names:` is not `name:`, and an indented key belongs to its parent.
        assert_eq!(field("names: a\n  name: b", "name"), Ok(None));
    }

    #[test]
    fn checks_names_and_descriptions_against_the_spec() {
        let dir = std::env::temp_dir().join(format!("mrpip-skill-spec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let long = "x".repeat(1025);
        for (name, description) in [
            ("ok", "fine"),
            ("-lead", "x"),
            ("trail-", "x"),
            ("dou--ble", "x"),
            ("long", &*long),
            ("empty", "''"),
        ] {
            skill(
                &dir,
                name,
                &format!("---\nname: {name}\ndescription: {description}\n---\n"),
            );
        }
        let found = discover(&dir, None);
        let broken: Vec<&str> = found
            .iter()
            .filter(|(_, s)| s.is_err())
            .map(|(n, _)| &**n)
            .collect();
        assert_eq!(broken, ["-lead", "dou--ble", "empty", "long", "trail-"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
