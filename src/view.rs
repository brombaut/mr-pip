//! The orchestrator view: the rows above the input box with the user's goals
//! (#123) and who on the crew is working on what (#120). With the detail
//! hidden (#119), also Mr. Pip's last few tool calls and, once he moves on, the
//! one line that stays of them. Pure: the chat loop in
//! `terminal.rs` feeds it events and decides when to draw.
use crate::agent::AgentEvent;
use crate::chat::{Split, Stats};
use crate::goals::{self, Goal, Status};
use crate::redact::redact;
use crate::render::{ACCENT, DIM, RESET, Style, display_event, hidden};
use crate::tools::{ToolCall, ToolEvent, ToolOutcome};
use std::collections::VecDeque;
use std::io;
use std::time::{Duration, Instant};

/// One crew member's run, by id (`socks#1`).
struct Run {
    id: String,
    task: String,
    started: Instant,
    /// (input, output) tokens of this run's requests so far (#120, #126).
    tokens: (u64, u64),
    /// What those cost (#130).
    cost: Split,
    /// Characters of the reply arriving now, until its usage is known.
    arriving: usize,
    /// How it ended (`done`, `failed`, `stopped`) and how long it took.
    ended: Option<(&'static str, Duration)>,
}

/// How many finished goals stay on screen, checked off (#123).
const DONE_SHOWN: usize = 3;
/// How many of Mr. Pip's calls show while he works (#119).
const RECENT_SHOWN: usize = 3;
/// Columns of a crew member's task that matter more than the token count.
const TASK_ROOM: usize = 20;

#[derive(Default)]
pub(crate) struct View {
    goals: Vec<Goal>,
    crew: Vec<Run>,
    /// Mr. Pip's last few calls, one short line each (#119).
    recent: VecDeque<String>,
    /// His calls that worked since the last summary line, by tool.
    counts: Vec<(String, usize)>,
    /// What was edited since then, by anyone: verb, path, lines added, removed.
    edits: Vec<(&'static str, String, usize, usize)>,
    /// The edit approved last, until its result.
    asked: Option<(&'static str, String, usize, usize)>,
    /// Mr. Pip's current call was shown in an approval prompt.
    prompted: bool,
}

impl View {
    pub(crate) fn new(goals: &[Goal]) -> Self {
        Self {
            goals: goals.to_vec(),
            ..Self::default()
        }
    }

    /// `stats`: for the prices in effect.
    pub(crate) fn event(&mut self, event: &AgentEvent<'_>, stats: &Stats) {
        if let Some(goals) = goals::set_by(event) {
            self.goals = goals;
        }
        let AgentEvent::Crew(id, inner) = event else {
            return;
        };
        match inner {
            AgentEvent::Task(task) => self.crew.push(Run {
                id: (*id).to_owned(),
                task: one_line(task),
                started: Instant::now(),
                tokens: (0, 0),
                cost: Split::default(),
                arriving: 0,
                ended: None,
            }),
            AgentEvent::TextDelta(text) => self.arriving(id, text.chars().count()),
            AgentEvent::UnseenDelta(chars) => self.arriving(id, *chars),
            AgentEvent::Response(reply) => {
                if let Some(run) = self.running(id) {
                    run.tokens.0 += reply.usage.input_tokens;
                    run.tokens.1 += reply.usage.output_tokens;
                    run.cost.add(&reply.model, &reply.usage, stats.prices());
                    run.arriving = 0;
                }
            }
            AgentEvent::Stopped(how) => {
                if let Some(run) = self.running(id) {
                    run.ended = Some((how, run.started.elapsed()));
                    // Cut off: only what was reported counts.
                    run.arriving = 0;
                }
            }
            _ => {}
        }
    }

    fn arriving(&mut self, id: &str, chars: usize) {
        if let Some(run) = self.running(id) {
            run.arriving += chars;
        }
    }

    fn running(&mut self, id: &str) -> Option<&mut Run> {
        let mut runs = self.crew.iter_mut();
        runs.find(|run| run.id == id && run.ended.is_none())
    }

    /// A tool call or result (a crew member's too) while the detail is hidden
    /// (#119): what must print now, which is only Mr. Pip's calls that failed
    /// or were cut off. A crew member's are theirs to deal with.
    pub(crate) fn tool(&mut self, event: &AgentEvent<'_>, style: Style) -> io::Result<Vec<u8>> {
        let mut print = Vec::new();
        let (tool, own) = match event {
            AgentEvent::Tool(tool) => (tool, true),
            AgentEvent::Crew(_, AgentEvent::Tool(tool)) => (tool, false),
            _ => return Ok(print),
        };
        // What was edited is worth a word whoever did it.
        if let ToolEvent::Finished(call, outcome) = tool
            && call.name == "edit_file"
            && let Some((verb, path, plus, minus)) = self.asked.take()
            && let ToolOutcome::Success { .. } = outcome
        {
            match self.edits.iter_mut().find(|edit| edit.1 == path) {
                Some(edit) => (edit.2, edit.3) = (edit.2 + plus, edit.3 + minus),
                None => self.edits.push((verb, path, plus, minus)),
            }
        }
        // The goals and the crew have rows of their own.
        match tool {
            ToolEvent::Requested(call) if own => {
                self.prompted = false;
                match call.name.as_str() {
                    "goals" => {}
                    "delegate" => self.recent.clear(),
                    _ => self.recent.push_back(short(call)?),
                }
                if self.recent.len() > RECENT_SHOWN {
                    self.recent.pop_front();
                }
            }
            ToolEvent::Finished(call, outcome)
                if own && !["goals", "delegate"].contains(&&*call.name) =>
            {
                match outcome {
                    ToolOutcome::Success { .. } if call.name == "edit_file" => {}
                    ToolOutcome::Success { .. } => {
                        match self.counts.iter_mut().find(|(name, _)| *name == call.name) {
                            Some((_, count)) => *count += 1,
                            None => self.counts.push((call.name.clone(), 1)),
                        }
                    }
                    ToolOutcome::Failed { .. }
                    | ToolOutcome::Error { .. }
                    | ToolOutcome::Interrupted {
                        side_effects_uncertain: true,
                        ..
                    } => {
                        if !self.prompted {
                            let asked = AgentEvent::Tool(ToolEvent::Requested(call));
                            display_event(asked, style, &mut io::sink(), &mut print)?;
                        }
                        display_event(*event, style, &mut io::sink(), &mut print)?;
                    }
                    // The user said no, or stopped it before it ran.
                    ToolOutcome::Rejected { .. } | ToolOutcome::Interrupted { .. } => {}
                }
            }
            _ => {}
        }
        Ok(print)
    }

    /// An action that needs approval; `shown`: Mr. Pip's, in a prompt on screen.
    pub(crate) fn asked(&mut self, action: &str, shown: bool) {
        self.prompted |= shown;
        let Some((head, diff)) = action
            .strip_prefix("edit_file ")
            .and_then(|edit| edit.split_once(":\n"))
        else {
            return;
        };
        let (verb, path) = match head.strip_prefix("create ") {
            Some(path) => ("created", path),
            None => ("edited", head),
        };
        let lines = |sign| diff.lines().filter(|line| line.starts_with(sign)).count();
        self.asked = Some((verb, one_line(path), lines('+'), lines('-')));
    }

    /// The detail now prints (#119): nothing is left to sum up.
    pub(crate) fn forget_tools(&mut self) {
        self.recent.clear();
        self.counts.clear();
        self.edits.clear();
    }

    /// `read 6 files, ran 3 commands, edited src/chat.rs +12 −3`.
    fn summary(&self) -> String {
        let mut parts: Vec<String> = self
            .counts
            .iter()
            .map(|(name, count)| {
                let (verb, one, many) = match name.as_str() {
                    "read_file" => ("read", "file", "files"),
                    "list_files" => ("listed", "folder", "folders"),
                    "code_search" => ("ran", "code search", "code searches"),
                    "bash" => ("ran", "command", "commands"),
                    "web_search" => ("ran", "web search", "web searches"),
                    "web_fetch" => ("fetched", "page", "pages"),
                    "remember" => ("saved", "note", "notes"),
                    "skill" => ("loaded", "skill", "skills"),
                    _ => ("made", "other call", "other calls"),
                };
                format!("{verb} {count} {}", if *count == 1 { one } else { many })
            })
            .collect();
        parts.extend(self.edits.iter().map(|(verb, path, plus, minus)| {
            let minus = match minus {
                0 => String::new(),
                minus => format!(" −{minus}"),
            };
            format!("{verb} {path} +{plus}{minus}")
        }));
        parts.join(", ")
    }

    /// Rows of at most `width` columns and at most `limit` of them, so the
    /// live region never outgrows the screen it is redrawn on.
    pub(crate) fn rows(&self, style: Style, width: usize, limit: usize) -> Vec<String> {
        let (dim, reset) = (style.paint(DIM), style.paint(RESET));
        let mut rows = Vec::new();
        let mut crew = crew_rows(
            &self.crew,
            if self.goals.is_empty() {
                "    "
            } else {
                "        "
            },
            width,
        );
        if !self.goals.is_empty() {
            rows.push(format!("{dim}{}{reset}", clip("  Goals", width)));
        }
        let done = |goal: &&Goal| goal.status == Status::Done;
        let mut older = self
            .goals
            .iter()
            .filter(done)
            .count()
            .saturating_sub(DONE_SHOWN);
        for goal in &self.goals {
            if goal.status == Status::Done && older > 0 {
                older -= 1;
                continue;
            }
            let (mark, on) = match goal.status {
                Status::Done => ('✓', dim),
                Status::Active => ('●', style.paint(ACCENT)),
                Status::Open => ('○', dim),
            };
            let row = clip(&format!("    {mark} {}", one_line(&goal.goal)), width);
            // Only the active goal is at full strength: its mark in Pip's orange.
            let row = match row.split_once("● ") {
                Some((lead, text)) if goal.status == Status::Active => {
                    format!("{lead}{on}●{reset} {text}")
                }
                _ => format!("{on}{row}{reset}"),
            };
            rows.push(row);
            if goal.status == Status::Active {
                rows.append(&mut crew);
            }
        }
        rows.append(&mut crew);
        // Mr. Pip's calls come first but give way first.
        let room = limit.saturating_sub(rows.len()).min(self.recent.len());
        let recent = self.recent.iter().skip(self.recent.len() - room);
        let recent = recent.map(|call| {
            let row = clip(&format!("    ⎿ {call}"), width);
            format!("{dim}{row}{reset}")
        });
        rows.splice(..0, recent);
        if rows.len() > limit {
            let more = rows.len() - limit.saturating_sub(1);
            rows.truncate(limit.saturating_sub(1));
            if limit > 0 {
                let more = clip(&format!("    … {more} more"), width);
                rows.push(format!("{dim}{more}{reset}"));
            }
        }
        rows
    }

    /// What stays in scrollback once nobody on the crew is working: the calls
    /// and edits since the last time, summed up (#119), and the runs that
    /// ended. Their live rows go.
    pub(crate) fn settle(&mut self, style: Style, width: usize) -> String {
        if self.crew.iter().any(|run| run.ended.is_none()) {
            return String::new();
        }
        let summary = match self.summary() {
            none if none.is_empty() => None,
            summary => Some(format!("  ⎿ {summary}")),
        };
        self.forget_tools();
        crew_rows(&std::mem::take(&mut self.crew), "  ⎿ ", width)
            .into_iter()
            .chain(summary)
            .map(|row| format!("{}{row}{}\n", style.paint(DIM), style.paint(RESET)))
            .collect()
    }
}

/// The messages waiting for the turn to end (#129), the next to go first: a
/// row each, at most `limit`.
pub(crate) fn queued_rows(
    queue: &VecDeque<String>,
    style: Style,
    width: usize,
    limit: usize,
) -> Vec<String> {
    let mut rows: Vec<String> = queue
        .iter()
        .map(|line| format!("  queued: {}", one_line(line)))
        .collect();
    if rows.len() > limit {
        rows.truncate(limit.saturating_sub(1));
        if limit > 0 {
            rows.push(format!("  … {} more queued", queue.len() - rows.len()));
        }
    }
    let (dim, reset) = (style.paint(DIM), style.paint(RESET));
    rows.iter()
        .map(|row| format!("{dim}{}{reset}", clip(row, width)))
        .collect()
}

/// `socks#1  Finding the tool lines  38s · 12.1k in ~$0.02 · 320 out ~$0.01`, in columns.
fn crew_rows(crew: &[Run], indent: &str, width: usize) -> Vec<String> {
    let longest = |text: fn(&Run) -> &str| {
        let lengths = crew.iter().map(|run| text(run).chars().count());
        lengths.max().unwrap_or(0)
    };
    let names = longest(|run| &run.id);
    let mut times: Vec<String> = crew
        .iter()
        .map(|run| match run.ended {
            Some((how, took)) => format!("{how} · {}", seconds(took)),
            None => seconds(run.started.elapsed()),
        })
        .collect();
    let count = |(run, time): (&Run, &String), costs: bool| {
        let ((input, output), mut text) = (run.tokens, time.clone());
        let [in_cost, out_cost] = match costs {
            true => run.cost.shown(),
            false => Default::default(),
        };
        // Not known until the first reply ends.
        if input > 0 {
            text += &format!(" · {} in{in_cost}", short_count(input));
        }
        // `~` while a reply arrives: about 4 characters a token, as in `/context`.
        match run.arriving.div_ceil(4) as u64 {
            0 if run.tokens == (0, 0) => {}
            0 => text += &format!(" · {} out{out_cost}", short_count(output)),
            more => text += &format!(" · ~{} out{out_cost}", short_count(output + more)),
        }
        text
    };
    // On a narrow terminal the costs give way first, then the tokens, then the
    // task: who is working and whether they are done matter more.
    let room = |times: &[String]| {
        let time = times.iter().map(|time| time.chars().count()).max();
        width.saturating_sub(indent.chars().count() + names + 4 + time.unwrap_or(0))
    };
    let task = longest(|run| &run.task);
    for costs in [true, false] {
        let counted: Vec<String> = crew
            .iter()
            .zip(&times)
            .map(|row| count(row, costs))
            .collect();
        if room(&counted) >= task.min(TASK_ROOM) {
            times = counted;
            break;
        }
    }
    let tasks = task.min(room(&times));
    crew.iter()
        .zip(times)
        .map(|(run, time)| {
            let task = clip(&run.task, tasks);
            clip(
                &format!("{indent}{:<names$}  {task:<tasks$}  {time}", run.id),
                width,
            )
        })
        .collect()
}

/// A call as its `tool:` line shows it, without the label or color.
fn short(call: &ToolCall) -> io::Result<String> {
    let (mut line, event) = (Vec::new(), AgentEvent::Tool(ToolEvent::Requested(call)));
    display_event(event, Style::default(), &mut io::sink(), &mut line)?;
    let line = String::from_utf8_lossy(&line);
    Ok(one_line(line.trim_start_matches("tool: ")))
}

/// `950`, `12.4k`, `1.2M`.
fn short_count(count: u64) -> String {
    match count {
        0..1_000 => count.to_string(),
        1_000..1_000_000 => format!("{}.{}k", count / 1_000, count % 1_000 / 100),
        _ => format!("{}.{}M", count / 1_000_000, count % 1_000_000 / 100_000),
    }
}

fn seconds(time: Duration) -> String {
    match time.as_secs() {
        secs @ 0..60 => format!("{secs}s"),
        secs => format!("{}m {:02}s", secs / 60, secs % 60),
    }
}

/// Model text for one live row: likely credentials hidden (#70), nothing that
/// could move the cursor or reorder the row.
fn one_line(text: &str) -> String {
    let text = redact(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    text.chars()
        .map(|c| if hidden(c) { '\u{fffd}' } else { c })
        .collect()
}

/// `text` in at most `width` characters, ending in `…` when cut.
/// ponytail: one char = one column, as everywhere in the live region.
pub(crate) fn clip(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(width.saturating_sub(1)).collect();
    if width > 0 {
        cut.push('…');
    }
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crew(view: &mut View, id: &str, event: AgentEvent<'_>) {
        let stats = Stats::new(vec![("m".into(), [10.0, 100.0, 10.0, 10.0])]);
        view.event(&AgentEvent::Crew(id, &event), &stats);
    }

    #[test]
    fn hidden_detail_leaves_recent_calls_a_summary_and_failures() {
        let (mut view, plain) = (View::default(), Style::default());
        let ok = ToolOutcome::Success {
            output: serde_json::json!({}),
        };
        let run = |view: &mut View, name: &str, arguments: &str, outcome: &ToolOutcome| {
            let call = ToolCall {
                call_id: "c".into(),
                name: name.into(),
                arguments: arguments.into(),
            };
            let requested = AgentEvent::Tool(ToolEvent::Requested(&call));
            assert!(view.tool(&requested, plain).unwrap().is_empty());
            if name == "edit_file" {
                view.asked("edit_file a.rs:\n  x\n- b\n+ c\n+ d", false);
            }
            let finished = AgentEvent::Tool(ToolEvent::Finished(&call, outcome));
            String::from_utf8(view.tool(&finished, plain).unwrap()).unwrap()
        };
        for path in ["1", "2", "3", "4"] {
            let input = format!(r#"{{"path":"{path}"}}"#);
            assert_eq!(run(&mut view, "read_file", &input, &ok), "");
        }
        assert_eq!(view.rows(plain, 80, 2)[0], "    ⎿ read_file path=\"3\"");
        assert_eq!(view.rows(plain, 80, 9).len(), 3);
        run(&mut view, "edit_file", r#"{"path":"a.rs"}"#, &ok);
        run(&mut view, "edit_file", r#"{"path":"a.rs"}"#, &ok);
        let failed = ToolOutcome::Failed {
            output: serde_json::json!({"exit_code": 1}),
        };
        assert_eq!(
            run(&mut view, "bash", r#"{"command":"false"}"#, &failed),
            "tool: bash command=\"false\"\nresult: failed (exit_code=1)\n"
        );
        assert_eq!(
            view.settle(plain, 80),
            "  ⎿ read 4 files, edited a.rs +4 −2\n"
        );
        assert_eq!(view.settle(plain, 80), "");
        assert!(view.rows(plain, 80, 9).is_empty());
    }

    #[test]
    fn queued_messages_take_a_row_each_in_the_order_they_go() {
        let queue = VecDeque::from(["one\ntwo", "three", "four"].map(String::from));
        let rows = |width, limit| queued_rows(&queue, Style::default(), width, limit);
        assert_eq!(
            rows(80, 3),
            ["  queued: one two", "  queued: three", "  queued: four"]
        );
        assert_eq!(rows(80, 2), ["  queued: one two", "  … 2 more queued"]);
        assert_eq!(rows(12, 3)[0], "  queued: o…");
        assert!(rows(80, 0).is_empty());
    }

    #[test]
    fn goals_show_the_last_done_ones_and_the_crew_under_the_active_one() {
        let goal = |goal: &str, status| Goal {
            goal: goal.into(),
            status,
        };
        let mut view = View {
            goals: vec![
                goal("one", Status::Done),
                goal("two", Status::Done),
                goal("three", Status::Done),
                goal("four", Status::Done),
                goal("five", Status::Active),
                goal("six", Status::Open),
            ],
            ..View::default()
        };
        crew(&mut view, "socks#1", AgentEvent::Task("Looking"));
        let mut rows = [
            "  Goals",
            "    ✓ two",
            "    ✓ three",
            "    ✓ four",
            "    ● five",
            "        socks#1  Looking  0s",
            "    ○ six",
        ];
        assert_eq!(view.rows(Style::default(), 80, 20), rows);
        let color = Style {
            color: true,
            tty: true,
            verbose: false,
        };
        assert_eq!(
            view.rows(color, 80, 20)[4],
            format!("    {ACCENT}●{RESET} five")
        );
        // Between goals, the crew comes last.
        view.goals[4].status = Status::Open;
        rows[4..].clone_from_slice(&["    ○ five", "    ○ six", "        socks#1  Looking  0s"]);
        assert_eq!(view.rows(Style::default(), 80, 20), rows);
    }

    #[test]
    fn crew_rows_show_who_does_what_until_everyone_is_done() {
        let (mut view, plain) = (View::default(), Style::default());
        crew(
            &mut view,
            "socks#1",
            AgentEvent::Task("Finding\nthe \x1b lines"),
        );
        crew(
            &mut view,
            "garfield#1",
            AgentEvent::Task("Reviewing the plan"),
        );
        crew(&mut view, "garfield#1", AgentEvent::Stopped("done"));
        assert_eq!(
            view.rows(plain, 80, 10),
            [
                "    socks#1     Finding the \u{fffd} lines  0s",
                "    garfield#1  Reviewing the plan   done · 0s",
            ]
        );
        // Before the first reply ends only the output can be estimated.
        crew(&mut view, "socks#1", AgentEvent::UnseenDelta(40));
        assert!(view.rows(plain, 80, 10)[0].ends_with("0s · ~10 out"));
        // Each reply adds its tokens, on the row of whoever is working.
        let reply: crate::api::Response = serde_json::from_value(serde_json::json!({
            "id": "r", "model": "m", "status": "completed", "output": [],
            "usage": {"input_tokens": 6000, "output_tokens": 230}
        }))
        .unwrap();
        for id in ["socks#1", "socks#1", "garfield#1"] {
            crew(&mut view, id, AgentEvent::Response(&reply));
        }
        assert_eq!(
            view.rows(plain, 80, 10),
            [
                "    socks#1     Finding the \u{fffd} lines  0s · 12.0k in ~$0.12 · 460 out ~$0.05",
                "    garfield#1  Reviewing the plan   done · 0s",
            ]
        );
        // While a reply arrives, an estimate on top, until its usage replaces it.
        crew(&mut view, "socks#1", AgentEvent::UnseenDelta(300));
        crew(
            &mut view,
            "socks#1",
            AgentEvent::TextDelta(&"é".repeat(100)),
        );
        assert!(view.rows(plain, 80, 10)[0].ends_with("0s · 12.0k in ~$0.12 · ~560 out ~$0.05"));
        crew(&mut view, "socks#1", AgentEvent::Response(&reply));
        assert!(view.rows(plain, 80, 10)[0].ends_with("0s · 18.0k in ~$0.18 · 690 out ~$0.07"));
        // Too narrow for it all, the costs go first, then the tokens, then the task.
        assert!(view.rows(plain, 64, 10)[0].ends_with("0s · 18.0k in · 690 out"));
        assert!(view.rows(plain, 50, 10)[0].contains("Finding the \u{fffd} lines"));
        assert!(!view.rows(plain, 50, 10)[0].contains(" in"));
        assert_eq!(short_count(999), "999");
        assert_eq!(short_count(999_999), "999.9k");
        assert_eq!(short_count(1_250_000), "1.2M");
        for width in 0..60 {
            let rows = view.rows(plain, width, 10);
            assert!(rows.iter().all(|row| row.chars().count() <= width));
        }
        assert!(view.rows(plain, 40, 10)[1].ends_with("done · 0s"));
        assert_eq!(view.rows(plain, 80, 1), ["    … 2 more"]);
        assert!(view.rows(plain, 80, 0).is_empty());
        assert_eq!(view.settle(plain, 80), "", "socks is still working");
        crew(&mut view, "socks#1", AgentEvent::Stopped("failed"));
        assert_eq!(view.settle(plain, 80).lines().count(), 2);
        assert!(view.rows(plain, 80, 10).is_empty());
        assert_eq!(seconds(Duration::from_secs(125)), "2m 05s");
    }
}
