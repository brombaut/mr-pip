//! The orchestrator view (#120): the rows between the spinner and the input
//! box that say who on the crew is working on what. Pure: the chat loop in
//! `terminal.rs` feeds it events and decides when to draw.
use crate::agent::AgentEvent;
use crate::redact::redact;
use crate::render::{DIM, RESET, Style, hidden};
use std::time::{Duration, Instant};

/// One crew member's run, by id (`socks#1`).
struct Run {
    id: String,
    task: String,
    started: Instant,
    /// How it ended (`done`, `failed`, `stopped`) and how long it took.
    ended: Option<(&'static str, Duration)>,
}

#[derive(Default)]
pub(crate) struct View {
    crew: Vec<Run>,
}

impl View {
    pub(crate) fn event(&mut self, event: &AgentEvent<'_>) {
        let AgentEvent::Crew(id, inner) = event else {
            return;
        };
        match inner {
            AgentEvent::Task(task) => self.crew.push(Run {
                id: (*id).to_owned(),
                task: one_line(task),
                started: Instant::now(),
                ended: None,
            }),
            AgentEvent::Stopped(how) => {
                let running = |run: &&mut Run| run.id == *id && run.ended.is_none();
                if let Some(run) = self.crew.iter_mut().find(running) {
                    run.ended = Some((how, run.started.elapsed()));
                }
            }
            _ => {}
        }
    }

    /// Rows of at most `width` columns and at most `limit` of them, so the
    /// live region never outgrows the screen it is redrawn on.
    pub(crate) fn rows(&self, style: Style, width: usize, limit: usize) -> Vec<String> {
        let mut rows = crew_rows(&self.crew, "    ", width);
        if rows.len() > limit {
            let more = rows.len() - limit.saturating_sub(1);
            rows.truncate(limit.saturating_sub(1));
            if limit > 0 {
                rows.push(clip(&format!("    … {more} more"), width));
            }
        }
        rows.iter()
            .map(|row| format!("{}{row}{}", style.paint(DIM), style.paint(RESET)))
            .collect()
    }

    /// The runs that ended, as lines that stay in scrollback, once nobody is
    /// working; their live rows go.
    pub(crate) fn settle(&mut self, style: Style, width: usize) -> String {
        if self.crew.iter().any(|run| run.ended.is_none()) {
            return String::new();
        }
        crew_rows(&std::mem::take(&mut self.crew), "  ", width)
            .iter()
            .map(|row| format!("{}{row}{}\n", style.paint(DIM), style.paint(RESET)))
            .collect()
    }
}

/// `socks#1  Finding the tool lines  38s`, in columns.
fn crew_rows(crew: &[Run], indent: &str, width: usize) -> Vec<String> {
    let longest = |text: fn(&Run) -> &str| {
        let lengths = crew.iter().map(|run| text(run).chars().count());
        lengths.max().unwrap_or(0)
    };
    let names = longest(|run| &run.id);
    let times: Vec<String> = crew
        .iter()
        .map(|run| match run.ended {
            Some((how, took)) => format!("{how} · {}", seconds(took)),
            None => seconds(run.started.elapsed()),
        })
        .collect();
    let time = times.iter().map(|time| time.chars().count()).max();
    // The task gives way first: who is working and whether they are done
    // matter more on a narrow terminal.
    let room = width.saturating_sub(indent.len() + names + 4 + time.unwrap_or(0));
    let tasks = longest(|run| &run.task).min(room);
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
        view.event(&AgentEvent::Crew(id, &event));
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
