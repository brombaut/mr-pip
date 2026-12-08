//! Read-only explorers (#97): on a terminal, `/skill` and `/memory` open a
//! full-screen list of skills or instruction files, and Enter reads one in a
//! scrollable Markdown view. Browsing never calls the model, runs a skill or
//! touches history. `/crews` (#133) lists the saved crews with the highlighted
//! one's lineup below, and Enter picks it.
use crate::chat::instruction_files;
use crate::line_editor::Key;
use crate::render::{ACCENT, DIM, RESET, display_text, page_lines, short_path};
use crate::skills;
use std::path::Path;

/// One row of the list, and what the reader shows for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// `project`, `user` or `broken`.
    pub tag: &'static str,
    /// One line beside the name: a description, a note, why it is broken.
    pub about: String,
    pub path: String,
    /// Markdown for the reader.
    pub body: String,
    /// A working skill, whose description heads its instructions.
    pub skill: bool,
}

/// What a key did.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Stay,
    Close,
    /// Enter on a crew (#133): its name.
    Pick(String),
}

pub struct Explorer {
    title: String,
    entries: Vec<Entry>,
    empty: &'static str,
    /// `/memory`'s notes filter: the notes alone, and whether it is on.
    notes: Option<(Vec<Entry>, &'static str)>,
    filtered: bool,
    selected: usize,
    /// The list's first visible row.
    top: usize,
    /// The reader's first visible line, while one is open.
    reading: Option<usize>,
    /// Rows the last draw had for content, for Page Up/Down.
    page: usize,
    /// `/crews` (#133): Enter picks the row, whose body shows below the list.
    pick: bool,
    /// What a pick list calls its rows: `crews`, `models`.
    what: &'static str,
    /// Typing filters the list (`/model`'s, which can be long): what is
    /// typed, and every row, of which `entries` holds the matches.
    search: Option<(String, Vec<Entry>)>,
}

impl Explorer {
    fn new(title: &'static str, entries: Vec<Entry>, empty: &'static str) -> Self {
        Self {
            title: title.into(),
            entries,
            empty,
            notes: None,
            filtered: false,
            selected: 0,
            top: 0,
            reading: None,
            page: 10,
            pick: false,
            what: "crews",
            search: None,
        }
    }

    /// A list to pick one row from, starting on the row named `current`.
    fn picker(title: &'static str, what: &'static str, entries: Vec<Entry>, current: &str) -> Self {
        let mut explorer = Self::new(title, entries, "Nothing to pick.");
        (explorer.pick, explorer.what) = (true, what);
        explorer.selected = explorer
            .entries
            .iter()
            .position(|entry| entry.name == current)
            .unwrap_or(0);
        explorer
    }

    fn row(name: &str, tag: &'static str, about: String) -> Entry {
        Entry {
            name: name.to_owned(),
            tag,
            about,
            path: String::new(),
            body: String::new(),
            skill: false,
        }
    }

    /// `/model` on a terminal: the provider's models, the one in use tagged;
    /// typing filters them. Enter picks one for the next step.
    pub fn models(models: Vec<String>, current: &str) -> Self {
        let entries = models
            .iter()
            .map(|model| {
                Self::row(
                    model,
                    if model == current { "in use" } else { "" },
                    String::new(),
                )
            })
            .collect();
        let mut explorer = Self::picker("Models", "models", entries, current);
        explorer.search = Some((String::new(), explorer.entries.clone()));
        explorer
    }

    /// Who gets `model`: Mr. Pip first, then the crew, each with the model
    /// they are on (`members`: name and model).
    pub fn members(model: &str, members: Vec<(String, String)>) -> Self {
        let entries = members
            .into_iter()
            .map(|(name, on)| Self::row(&name, "", format!("now {on}")))
            .collect();
        let mut explorer = Self::picker("", "crew members", entries, "pip");
        explorer.title = format!("Give {model} to");
        explorer
    }

    /// Narrows the list to rows containing what is typed.
    fn refilter(&mut self) {
        if let Some((typed, all)) = &self.search {
            let typed = typed.to_lowercase();
            self.entries = all
                .iter()
                .filter(|entry| entry.name.to_lowercase().contains(&typed))
                .cloned()
                .collect();
            (self.selected, self.top) = (0, 0);
        }
    }

    /// The saved crews (#133), the one in use tagged; Enter picks one.
    pub fn crews(lineups: Vec<crate::chat::Lineup>, active: &str) -> Self {
        let entries = lineups
            .into_iter()
            .map(|crew| Entry {
                tag: if crew.name == active { "in use" } else { "" },
                body: crew.rows().join("\n"),
                about: crew.provider,
                path: String::new(),
                skill: false,
                name: crew.name,
            })
            .collect();
        let mut explorer = Self::new("Crews", entries, "No crews.");
        explorer.pick = true;
        explorer.selected = explorer
            .entries
            .iter()
            .position(|entry| entry.tag == "in use")
            .unwrap_or(0);
        explorer
    }

    /// The skills `/skill <name>` would find, the project's first on a name
    /// in both, broken ones shown with why.
    pub fn skills(workspace: &Path, home: Option<&Path>) -> Self {
        let entries = skills::discover(workspace, home)
            .into_iter()
            .map(|(name, skill)| match skill {
                Ok(skill) => Entry {
                    tag: if skill.path.starts_with(workspace) {
                        "project"
                    } else {
                        "user"
                    },
                    about: skill.description,
                    path: skill.path.display().to_string(),
                    body: skill.body,
                    skill: true,
                    name,
                },
                Err(why) => Entry {
                    name,
                    tag: "broken",
                    about: why.clone(),
                    path: String::new(),
                    body: format!("This skill cannot be used until it is fixed:\n\n{why}"),
                    skill: false,
                },
            })
            .collect();
        Self::new(
            "Skills",
            entries,
            "No skills found. Add <name>/SKILL.md under .agents/skills/ in the repo or ~/.agents/skills/.",
        )
    }

    /// The instruction files loaded into the prompt, in load order; `n`
    /// narrows them to the notes `remember` saved in them.
    pub fn memory(workspace: &Path, home: Option<&Path>) -> Self {
        let (files, cut) = instruction_files(workspace, home);
        let user = home.map(|home| home.join(".agents"));
        let last = files.len().saturating_sub(1);
        let (mut entries, mut notes) = (Vec::new(), Vec::new());
        for (index, (path, text)) in files.into_iter().enumerate() {
            let tag = match &user {
                Some(user) if path.starts_with(user) => "user",
                _ => "project",
            };
            let shown = short_path(&path);
            for note in notes_in(&text) {
                notes.push(Entry {
                    name: note.lines().next().unwrap_or_default().to_owned(),
                    tag,
                    about: shown.clone(),
                    path: path.display().to_string(),
                    body: note,
                    skill: false,
                });
            }
            let cut = cut && index == last;
            entries.push(Entry {
                name: shown,
                tag,
                about: match cut {
                    true => "cut at the 32 KiB cap: the rest is not loaded".into(),
                    false => format!("{} lines", text.lines().count()),
                },
                path: path.display().to_string(),
                body: match cut {
                    true => format!("{text}\n\n(cut here: the rest is past the 32 KiB cap)"),
                    false => text,
                },
                skill: false,
            });
        }
        let mut explorer = Self::new(
            "Memory",
            entries,
            "No instruction files are loaded (AGENTS.md or CLAUDE.md in the repo, ~/.agents/AGENTS.md).",
        );
        explorer.notes = Some((
            notes,
            "No notes yet. Mr. Pip saves them with remember, under ## Notes in AGENTS.md.",
        ));
        explorer
    }

    fn shown(&self) -> &[Entry] {
        match &self.notes {
            Some((notes, _)) if self.filtered => notes,
            _ => &self.entries,
        }
    }

    pub fn key(&mut self, key: Key) -> Step {
        // In a filtered list, letters are the filter, not shortcuts.
        if let Some((typed, _)) = &mut self.search {
            match key {
                Key::Char(c) => {
                    typed.push(c);
                    self.refilter();
                    return Step::Stay;
                }
                Key::Backspace => {
                    typed.pop();
                    self.refilter();
                    return Step::Stay;
                }
                _ => {}
            }
        }
        let count = self.shown().len();
        let page = self.page.max(1);
        match (self.reading, key) {
            (Some(_), Key::Esc | Key::Left | Key::Char('q')) => self.reading = None,
            (None, Key::Esc | Key::Char('q')) => return Step::Close,
            (Some(line), key) => {
                self.reading = Some(match key {
                    Key::Up | Key::Char('k') => line.saturating_sub(1),
                    Key::Down | Key::Char('j') => line + 1,
                    Key::PageUp | Key::Char('b') => line.saturating_sub(page),
                    Key::PageDown | Key::Char(' ') => line + page,
                    Key::Home | Key::Char('g') => 0,
                    // Held to the last page when drawn.
                    Key::End | Key::Char('G') => usize::MAX,
                    _ => line,
                })
            }
            (None, Key::Enter) if self.pick && count > 0 => {
                return Step::Pick(self.entries[self.selected].name.clone());
            }
            (None, Key::Enter | Key::Right) if count > 0 && !self.pick => self.reading = Some(0),
            (None, Key::Char('n')) if self.notes.is_some() => {
                self.filtered = !self.filtered;
                (self.selected, self.top) = (0, 0);
            }
            (None, key) => {
                let last = count.saturating_sub(1);
                self.selected = match key {
                    Key::Up | Key::Char('k') => self.selected.saturating_sub(1),
                    Key::Down | Key::Char('j') => (self.selected + 1).min(last),
                    Key::PageUp => self.selected.saturating_sub(page),
                    Key::PageDown => (self.selected + page).min(last),
                    Key::Home | Key::Char('g') => 0,
                    Key::End | Key::Char('G') => last,
                    _ => self.selected,
                }
            }
        }
        Step::Stay
    }

    /// Exactly `rows` rows of at most `width` columns.
    pub fn render(&mut self, width: usize, rows: usize, color: bool) -> Vec<String> {
        let paint = |code: &str, text: &str| match color {
            true => format!("{code}{text}{RESET}"),
            false => text.to_owned(),
        };
        let rule = paint(DIM, &"─".repeat(width));
        let mut out = Vec::new();
        let (hints, at) = match self.reading {
            Some(line) => {
                let entry = self.shown()[self.selected].clone();
                out.push(paint(
                    ACCENT,
                    &fit(&format!("{} · {}", entry.name, entry.tag), width),
                ));
                out.push(paint(DIM, &fit(&entry.path, width)));
                out.push(rule.clone());
                let mut lines = page_lines(color, &entry.body, width);
                // A skill's description heads its instructions.
                if entry.skill {
                    let about = page_lines(false, &entry.about, width);
                    lines.splice(
                        0..0,
                        about.iter().map(|l| paint(DIM, l)).chain([String::new()]),
                    );
                }
                let room = rows.saturating_sub(5);
                let line = line.min(lines.len().saturating_sub(room));
                self.reading = Some(line);
                self.page = room;
                out.extend(lines.iter().skip(line).take(room).cloned());
                out.resize(3 + room, String::new());
                let end = (line + room).min(lines.len());
                (
                    "↑↓ pgup pgdn home end · esc back".into(),
                    format!("{}–{end}/{}", (line + 1).min(end), lines.len()),
                )
            }
            None => {
                let filtered = self.filtered;
                let (entries, empty) = match &self.notes {
                    Some((notes, empty)) if filtered => (notes, *empty),
                    _ => (&self.entries, self.empty),
                };
                let what = match (&self.notes, filtered) {
                    (_, true) => "notes",
                    (Some(_), false) => "files",
                    (None, _) if self.pick => self.what,
                    (None, _) => "skills",
                };
                // The highlighted crew's lineup, under the list (#133).
                let lineup: Vec<String> = match entries.get(self.selected) {
                    Some(entry) if self.pick && !entry.body.is_empty() => {
                        std::iter::once(rule.clone())
                            .chain(entry.body.lines().map(|l| fit(&display_text(l), width)))
                            .collect()
                    }
                    _ => Vec::new(),
                };
                let typed = match &self.search {
                    Some((typed, _)) if !typed.is_empty() => format!(" · {typed}"),
                    Some(_) => " · type to filter".into(),
                    None => String::new(),
                };
                out.push(paint(
                    ACCENT,
                    &fit(
                        &format!("{} · {} {what}{typed}", self.title, entries.len()),
                        width,
                    ),
                ));
                out.push(rule.clone());
                let room = rows.saturating_sub(4 + lineup.len());
                self.page = room;
                if entries.is_empty() {
                    out.extend(
                        page_lines(false, empty, width)
                            .into_iter()
                            .map(|l| paint(DIM, &l)),
                    );
                }
                // Keep the selection in view.
                if self.selected < self.top {
                    self.top = self.selected;
                } else if room > 0 && self.selected >= self.top + room {
                    self.top = self.selected + 1 - room;
                }
                let name_width = entries
                    .iter()
                    .map(|e| e.name.chars().count())
                    .max()
                    .unwrap_or(0);
                let name_width = name_width.min(width / 3);
                for (index, entry) in entries.iter().enumerate().skip(self.top).take(room) {
                    let mark = if index == self.selected { "›" } else { " " };
                    let name = fit(&display_text(&entry.name), name_width);
                    let row = fit(
                        &format!(
                            "{mark} {name:<name_width$}  {:<7}  {}",
                            entry.tag,
                            display_text(&entry.about)
                        ),
                        width,
                    );
                    out.push(match (index == self.selected, entry.tag) {
                        (true, _) => paint("\x1b[7m", &row),
                        (false, "broken") => paint(DIM, &row),
                        _ => row,
                    });
                }
                out.resize(2 + room, String::new());
                out.extend(lineup);
                let mut hints = vec![
                    "↑↓ move",
                    if self.pick {
                        "enter pick"
                    } else {
                        "enter read"
                    },
                ];
                if self.notes.is_some() {
                    hints.push(if filtered {
                        "n all files"
                    } else {
                        "n notes only"
                    });
                }
                hints.push("esc close");
                let at = match entries.len() {
                    0 => String::new(),
                    count => format!("{}/{count}", self.selected + 1),
                };
                (hints.join(" · "), at)
            }
        };
        out.push(rule);
        // The position stays; the hints give way on a narrow terminal.
        let at_width = at.chars().count();
        let line = match width > at_width + 1 && !at.is_empty() {
            true => {
                let hints = fit(&hints, width - at_width - 1);
                let gap = width - at_width - hints.chars().count();
                format!("{hints}{}{at}", " ".repeat(gap))
            }
            false => fit(&hints, width),
        };
        out.push(paint(DIM, &line));
        // A terminal shorter than the frame keeps its top rows.
        out.truncate(rows);
        out.resize(rows, String::new());
        out
    }

    /// The listed names, for tests.
    #[cfg(test)]
    fn names(&self) -> Vec<&str> {
        self.shown().iter().map(|e| e.name.as_str()).collect()
    }
}

/// `text` on one line in `width` columns, cut with `…` if longer.
fn fit(text: &str, width: usize) -> String {
    let text: String = display_text(text).replace(['\n', '\t'], " ");
    if text.chars().count() <= width {
        return text;
    }
    let mut cut: String = text.chars().take(width.saturating_sub(1)).collect();
    if width > 0 {
        cut.push('…');
    }
    cut
}

/// The notes under `## Notes` (to the next heading), one per `- ` item,
/// continuation lines included.
fn notes_in(text: &str) -> Vec<String> {
    let mut notes: Vec<String> = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        if line.starts_with('#') {
            inside = line.trim_end() == "## Notes";
        } else if !inside || line.trim().is_empty() {
        } else if let Some(note) = line.strip_prefix("- ") {
            notes.push(note.trim().to_owned());
        } else if let Some(last) = notes.last_mut() {
            last.push('\n');
            last.push_str(line.trim());
        }
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{create_dir_all, write};

    fn press(explorer: &mut Explorer, keys: &[Key]) -> Step {
        let mut step = Step::Stay;
        for key in keys {
            explorer.render(40, 12, false);
            step = explorer.key(*key);
        }
        step
    }

    #[test]
    fn crews_start_on_the_one_in_use_show_its_lineup_and_pick_with_enter() {
        let file = crate::config::ConfigFile::parse(
            "base_url = 'u'\ndefault_model = 'a'\n[members.felix]\ndescription = 'Reviews SQL migrations against the schema rules'\nprompt = 'p'\n[crews.hard]\ndefault_model = 'big'\n[crews.hard.models]\nsocks = 's'\n",
        )
        .unwrap();
        let mut explorer = Explorer::crews(crate::chat::lineups(&file), "hard");
        let screen = explorer.render(60, 20, false).join("\n");
        assert!(screen.contains("Crews · 2 crews"), "{screen}");
        assert!(
            screen.contains("› hard     in use   responses  u"),
            "{screen}"
        );
        assert!(screen.contains("pip        big"), "{screen}");
        assert!(screen.contains("socks      s"), "{screen}");
        // Who does what (#148): a built-in's job, a member's description cut short.
        assert!(screen.contains("Explores the codebase"), "{screen}");
        let wide = explorer.render(80, 20, false).join("\n");
        assert!(
            wide.contains("felix      same as pip  Reviews SQL migrations against the schem…"),
            "{wide}"
        );
        assert!(screen.contains("enter pick"), "{screen}");
        // The lineup follows the highlight.
        press(&mut explorer, &[Key::Up]);
        assert!(
            explorer
                .render(60, 20, false)
                .join("\n")
                .contains("pip        a")
        );
        assert_eq!(
            press(&mut explorer, &[Key::Right, Key::Enter]),
            Step::Pick("default".into())
        );
        assert_eq!(press(&mut explorer, &[Key::Esc]), Step::Close);
    }

    /// `/model` (#139): typing filters the models, Enter picks one; then
    /// Mr. Pip is first among who gets it.
    #[test]
    fn models_filter_as_you_type_and_members_start_on_pip() {
        let models = ["gpt-6-luna", "gpt-6.2-sol", "claude-sonnet-5-5"].map(String::from);
        let mut explorer = Explorer::models(models.into(), "gpt-6.2-sol");
        let screen = explorer.render(60, 12, false).join("\n");
        assert!(
            screen.contains("Models · 3 models · type to filter"),
            "{screen}"
        );
        assert!(screen.contains("› gpt-6.2-sol        in use"), "{screen}");
        // `q` and `g` are letters here, not shortcuts.
        press(&mut explorer, &[Key::Char('c'), Key::Char('l')]);
        let screen = explorer.render(60, 12, false).join("\n");
        assert!(screen.contains("Models · 1 models · cl"), "{screen}");
        assert_eq!(
            press(&mut explorer, &[Key::Enter]),
            Step::Pick("claude-sonnet-5-5".into())
        );
        press(&mut explorer, &[Key::Backspace, Key::Backspace]);
        assert_eq!(press(&mut explorer, &[Key::Esc]), Step::Close);
        let members = [("pip", "gpt-6.2-sol"), ("socks", "same as Pip")]
            .map(|(name, on)| (name.to_owned(), on.to_owned()));
        let mut who = Explorer::members("claude-sonnet-5-5", members.into());
        let screen = who.render(60, 12, false).join("\n");
        assert!(
            screen.contains("Give claude-sonnet-5-5 to · 2 crew members"),
            "{screen}"
        );
        assert!(screen.contains("now same as Pip"), "{screen}");
        assert_eq!(press(&mut who, &[Key::Enter]), Step::Pick("pip".into()));
        assert_eq!(
            press(&mut who, &[Key::Down, Key::Enter]),
            Step::Pick("socks".into())
        );
    }

    #[test]
    fn browses_skills_reads_one_and_ignores_u() {
        let dir = std::env::temp_dir().join(format!("mrpip-explorer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (repo, home) = (dir.join("repo"), dir.join("home"));
        let empty = Explorer::skills(&repo, Some(&home)).render(60, 8, false);
        assert!(empty[2].starts_with("No skills found"), "{empty:?}");
        for (root, name, text) in [
            (
                &repo,
                "review",
                "---\nname: review\ndescription: Review a diff\n---\n# Steps\n".to_owned()
                    + &(1..=40)
                        .map(|n| format!("- step {n}\n"))
                        .collect::<String>(),
            ),
            (
                &home,
                "release",
                "---\nname: release\ndescription: Cut it\n---\nTag.".into(),
            ),
            (&home, "broken", "no frontmatter".into()),
        ] {
            create_dir_all(root.join(".agents/skills").join(name)).unwrap();
            write(
                root.join(".agents/skills").join(name).join("SKILL.md"),
                text,
            )
            .unwrap();
        }
        let mut explorer = Explorer::skills(&repo, Some(&home));
        assert_eq!(explorer.names(), ["broken", "release", "review"]);
        let list = explorer.render(60, 8, false);
        assert_eq!(list.len(), 8);
        assert!(list[0].starts_with("Skills · 3 skills"));
        assert!(list[2].contains("broken   broken"), "{list:?}");
        assert!(list[3].contains("release  user     Cut it"), "{list:?}");
        assert!(list[7].ends_with("1/3"));
        // `u` does nothing even when a working skill is selected.
        assert_eq!(
            press(&mut explorer, &[Key::Down, Key::Char('u')]),
            Step::Stay
        );
        assert_eq!((explorer.selected, explorer.reading), (1, None));
        // A broken skill still opens in the reader.
        assert_eq!(press(&mut explorer, &[Key::Home, Key::Enter]), Step::Stay);
        assert_eq!(explorer.reading, Some(0));
        // Into the long one: every line is reachable, the last page holds.
        assert_eq!(
            press(&mut explorer, &[Key::Esc, Key::End, Key::Enter]),
            Step::Stay
        );
        let page = explorer.render(40, 12, false);
        assert_eq!(page[0], "review · project");
        assert_eq!((&*page[3], &*page[5]), ("Review a diff", "# Steps"));
        press(&mut explorer, &[Key::End]);
        let page = explorer.render(40, 12, false);
        assert_eq!(page[9], "- step 40");
        assert!(page[11].ends_with("37–43/43"), "{page:?}");
        press(&mut explorer, &[Key::PageUp, Key::Home]);
        assert!(explorer.render(40, 12, false)[11].ends_with("1–7/43"));
        let reading = explorer.reading;
        assert_eq!(press(&mut explorer, &[Key::Char('u')]), Step::Stay);
        assert_eq!(explorer.reading, reading);
        assert_eq!(press(&mut explorer, &[Key::Esc, Key::Esc]), Step::Close);
        // Tiny and odd sizes still give exactly the rows asked for.
        for (width, rows) in [(1, 1), (5, 3), (200, 50)] {
            assert_eq!(explorer.render(width, rows, true).len(), rows);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn memory_lists_files_and_filters_to_their_notes() {
        let dir = std::env::temp_dir().join(format!("mrpip-explorer-mem-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (repo, home) = (dir.join("repo"), dir.join("home"));
        create_dir_all(repo.join(".git")).unwrap();
        create_dir_all(home.join(".agents")).unwrap();
        write(repo.join("AGENTS.md"), "# Rules\nBe kind.\n\n## Notes\n- 2026-01-01: tests use\n  cargo test\n\n## Later\n- not a note\n").unwrap();
        write(
            home.join(".agents/AGENTS.md"),
            "## Notes\n- 2026-02-02: likes tabs\n",
        )
        .unwrap();
        let mut explorer = Explorer::memory(&repo, Some(&home));
        assert_eq!(
            explorer.shown().iter().map(|e| e.tag).collect::<Vec<_>>(),
            ["project", "user"]
        );
        assert!(explorer.render(60, 8, false)[0].starts_with("Memory · 2 files"));
        press(&mut explorer, &[Key::Char('n')]);
        assert_eq!(
            explorer.names(),
            ["2026-01-01: tests use", "2026-02-02: likes tabs"]
        );
        press(&mut explorer, &[Key::Enter]);
        let page = explorer.render(60, 10, false);
        assert_eq!(page[3..5], ["2026-01-01: tests use", "cargo test"]);
        assert_eq!(
            press(&mut explorer, &[Key::Esc, Key::Char('n'), Key::Char('u')]),
            Step::Stay
        );
        assert_eq!(explorer.shown().len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn untrusted_text_is_neutralized_and_rows_fit() {
        let mut explorer = Explorer::new(
            "Skills",
            vec![Entry {
                name: "x\x1b[2J".into(),
                tag: "user",
                about: "a\x1b]52;c;evil\x07".into(),
                path: "p".into(),
                body: format!("\x1b[31m{}", "w".repeat(100)),
                skill: true,
            }],
            "",
        );
        for rows in [explorer.render(30, 8, false), {
            explorer.key(Key::Enter);
            explorer.render(30, 8, false)
        }] {
            for row in rows {
                assert!(!row.contains('\x1b') && !row.contains('\x07'), "{row:?}");
                assert!(row.chars().count() <= 30, "{row:?}");
            }
        }
    }
}
