//! `goals(goals)`: the user's high-level goals, as Mr. Pip understands them
//! (#123). Each call replaces the whole list. The agent keeps it outside
//! history, so it survives Esc, compaction and `/resume`, and the terminal
//! shows it. Nothing asks first: the user sees the list and corrects it.
use crate::agent::AgentEvent;
use crate::tools::{ToolEvent, ToolOutcome, ToolRegistry};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Not started.
    Open,
    /// Being worked on now, by you or the crew. At most one.
    Active,
    /// Reached and checked.
    Done,
}

#[derive(Deserialize, JsonSchema, Clone, PartialEq, Eq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Goal {
    /// The outcome the user wants, in a few words.
    pub goal: String,
    pub status: Status,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// The whole list, in order, finished goals included. It replaces the last one.
    goals: Vec<Goal>,
}

pub fn register_goals(registry: &mut ToolRegistry) -> Result<(), &'static str> {
    registry.register::<Input, _, _>(
        "goals",
        include_str!("../prompts/tools/goals.md").trim_end(),
        |input, _| async move {
            match check(&input.goals) {
                Ok(()) => ToolOutcome::Success {
                    output: json!({"goals": input.goals.len()}),
                },
                Err(error) => ToolOutcome::error(error),
            }
        },
    )
}

fn check(goals: &[Goal]) -> Result<(), &'static str> {
    if goals.iter().any(|goal| goal.goal.trim().is_empty()) {
        return Err("a goal must not be blank; the list is unchanged");
    }
    // The crew's rows hang under the active goal, so there can be only one.
    if goals.iter().filter(|g| g.status == Status::Active).count() > 1 {
        return Err("at most one goal can be active; the list is unchanged");
    }
    Ok(())
}

/// The list in a `goals` call's arguments, if the tool would take it.
pub fn parse(arguments: &str) -> Option<Vec<Goal>> {
    let input: Input = serde_json::from_str(arguments).ok()?;
    check(&input.goals).ok().map(|()| input.goals)
}

/// The new list, if this event set one.
pub fn set_by(event: &AgentEvent<'_>) -> Option<Vec<Goal>> {
    match event {
        AgentEvent::Tool(ToolEvent::Finished(call, ToolOutcome::Success { .. }))
            if call.name == "goals" =>
        {
            parse(&call.arguments)
        }
        _ => None,
    }
}

/// The list as text, for the model after a compaction and for piped output.
pub fn text(goals: &[Goal], separator: &str) -> String {
    let lines: Vec<String> = goals
        .iter()
        .map(|goal| {
            let status = match goal.status {
                Status::Open => "open",
                Status::Active => "active",
                Status::Done => "done",
            };
            format!("[{status}] {}", goal.goal.trim())
        })
        .collect();
    lines.join(separator)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_needs_text_in_every_goal_and_one_active_at_most() {
        let list = |statuses: [&str; 2]| {
            let goals = statuses.map(|status| json!({"goal": "Ship it", "status": status}));
            parse(&json!({"goals": goals}).to_string())
        };
        let goals = list(["done", "active"]).unwrap();
        assert_eq!(text(&goals, "; "), "[done] Ship it; [active] Ship it");
        assert_eq!(list(["active", "active"]), None);
        assert_eq!(list(["done", "someday"]), None);
        assert_eq!(parse(r#"{"goals":[{"goal":" ","status":"open"}]}"#), None);
        assert_eq!(parse(r#"{"goals":[]}"#), Some(Vec::new()));
    }
}
