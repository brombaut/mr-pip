//! The frontend-neutral part of a chat (#45): how a turn starts and ends, and
//! how approvals reach the user. A frontend (today only the terminal) supplies
//! input, shows events, answers prompts and decides when to cancel; the rules
//! for history, the session log and approvals live here so every frontend gets
//! the same ones.
use crate::agent::{Agent, AgentEvent, MessagesClient};
use crate::api::{ApiError, MessagesResponse};
use crate::session::{Resumed, Session};
use crate::tools::{Approval, Cancellation, Confirmation, ToolEvent, ToolFuture, ToolOutcome};
use serde_json::{Value, json};
use std::cell::Cell;
use std::io;
use tokio::sync::{
    mpsc::{self, Receiver, Sender},
    oneshot,
};

/// A proposed action waiting for the user. `action` is the exact text to show.
/// When the tool stops waiting (its confirm future is dropped), the prompt is
/// closed and can no longer approve anything.
pub struct Prompt {
    pub action: String,
    reply: oneshot::Sender<Approval>,
}

impl Prompt {
    pub fn is_closed(&self) -> bool {
        self.reply.is_closed()
    }

    pub async fn closed(&mut self) {
        self.reply.closed().await
    }

    /// Log the decision with the action it answers, then deliver it.
    pub fn answer(self, approval: Approval, session: Option<&Session>) -> io::Result<()> {
        if let Some(session) = session {
            session.record_approval(&self.action, approval)?;
        }
        let _ = self.reply.send(approval);
        Ok(())
    }
}

/// Tools ask here; the frontend reads the matching `Receiver<Prompt>`.
pub struct Approvals(Sender<Prompt>);

impl Approvals {
    pub fn new() -> (Self, Receiver<Prompt>) {
        let (sender, receiver) = mpsc::channel(1);
        (Self(sender), receiver)
    }
}

impl Confirmation for Approvals {
    fn confirm(&self, action: String) -> ToolFuture<Approval> {
        let sender = self.0.clone();
        Box::pin(async move {
            let (reply, answer) = oneshot::channel();
            if sender.send(Prompt { action, reply }).await.is_err() {
                return Approval::Unavailable;
            }
            answer.await.unwrap_or(Approval::Unavailable)
        })
    }
}

/// A turn that ran but is not settled yet: pass it to `finish`.
#[must_use]
pub struct Turn {
    committed: usize,
    response: Result<MessagesResponse, ApiError>,
    /// bash or edit_file ran (or may have): the turn can't be taken back (#40).
    changed: bool,
    /// The first failed log or display write; it cancelled the turn.
    failed: Option<io::Error>,
    /// This turn's (input, output) tokens.
    pub tokens: (u64, u64),
}

/// Why the frontend stopped a turn, if it did.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// Not stopped by the frontend.
    Normal,
    /// The user cancelled the turn (Esc) and the chat goes on.
    Cancelled,
    /// Shutting down (Ctrl-C).
    Interrupted,
}

pub enum Outcome {
    Reply(MessagesResponse),
    Failed(ApiError),
    /// `kept`: the turn stayed in history because something already changed.
    /// Otherwise it was removed whole and the message can be given back.
    Cancelled {
        kept: bool,
    },
    Interrupted,
}

/// Run one user turn. Every event goes to the session log, then `on_event`.
/// The first failed write cancels the turn; `finish` reports it.
pub async fn turn<C: MessagesClient>(
    agent: &mut Agent<C>,
    session: Option<&Session>,
    text: &str,
    cancellation: &Cancellation,
    on_event: &mut impl FnMut(AgentEvent<'_>) -> io::Result<()>,
) -> io::Result<Turn> {
    if let Some(session) = session {
        session.record("user", json!({"text": text}))?;
    }
    let committed = agent.history().len();
    let (changed, tokens) = (Cell::new(false), Cell::new((0, 0)));
    let mut failed = None;
    let response = agent
        .send_message_with_events(text, cancellation.clone(), &mut |event| {
            match event {
                AgentEvent::Response(reply) => {
                    let (input, output) = tokens.get();
                    tokens.set((
                        input + reply.usage.input_tokens,
                        output + reply.usage.output_tokens,
                    ));
                }
                AgentEvent::Tool(ToolEvent::Finished(call, outcome))
                    if matches!(call.name.as_str(), "bash" | "edit_file")
                        && match outcome {
                            ToolOutcome::Success { .. } | ToolOutcome::Failed { .. } => true,
                            ToolOutcome::Interrupted {
                                side_effects_uncertain,
                                ..
                            } => *side_effects_uncertain,
                            ToolOutcome::Error { .. } | ToolOutcome::Rejected { .. } => false,
                        } =>
                {
                    changed.set(true);
                }
                _ => {}
            }
            if failed.is_none()
                && let Err(error) = session
                    .map_or(Ok(()), |session| session.record_event(&event))
                    .and_then(|()| on_event(event))
            {
                failed = Some(error);
                cancellation.cancel();
            }
        })
        .await;
    Ok(Turn {
        committed,
        response,
        changed: changed.get(),
        failed,
        tokens: tokens.get(),
    })
}

/// Settle a turn: a cancelled turn that changed nothing is removed from
/// history, and the session log gets a `turn` line with what was committed.
pub fn finish<C: MessagesClient>(
    agent: &mut Agent<C>,
    session: Option<&Session>,
    turn: Turn,
    ending: Ending,
) -> io::Result<Outcome> {
    let outcome = match (ending, turn.response) {
        (Ending::Interrupted, _) => Outcome::Interrupted,
        (Ending::Cancelled, Err(ApiError::Cancelled)) => {
            if !turn.changed {
                agent.truncate_history(turn.committed);
            }
            Outcome::Cancelled { kept: turn.changed }
        }
        (_, Ok(reply)) => Outcome::Reply(reply),
        (_, Err(error)) => Outcome::Failed(error),
    };
    if let Some(session) = session {
        let (status, error) = match &outcome {
            Outcome::Interrupted => ("interrupted", None),
            Outcome::Cancelled { .. } => ("cancelled", None),
            Outcome::Reply(_) => ("ok", None),
            Outcome::Failed(error) => ("error", Some(error.to_string())),
        };
        session.record(
            "turn",
            json!({"status": status, "error": error, "messages": &agent.history()[turn.committed..]}),
        )?;
    }
    match turn.failed {
        Some(error) => Err(error),
        None => Ok(outcome),
    }
}

/// What the user typed at the prompt (#44).
#[derive(Debug, PartialEq, Eq)]
pub enum Line<'a> {
    /// Send this to the model. `//text` sends `/text`.
    Message(&'a str),
    Command(Command<'a>),
    Exit,
    /// Unknown command or wrong arguments: show it, send nothing.
    Invalid(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command<'a> {
    Help,
    New,
    Resume(&'a str),
    Sessions,
    Model(Option<&'a str>),
    Config,
}

const HELP: &str = "\
/help              list commands
/new               start a fresh session (alias /clear)
/resume [id|last]  switch to a saved session (default: last)
/sessions          list recent saved sessions
/model [id]        show the model, or switch it from the next turn on
/config            show the active settings (never the key)
/exit              quit (alias /quit)
Start a message with // to send one that begins with /.";

pub fn parse(line: &str) -> Line<'_> {
    let Some(rest) = line.trim_start().strip_prefix('/') else {
        return Line::Message(line);
    };
    if rest.starts_with('/') {
        return Line::Message(rest);
    }
    let mut words = rest.split_whitespace();
    let name = words.next().unwrap_or("");
    let (arg, extra) = (words.next(), words.next());
    let command = match (name, arg) {
        _ if extra.is_some() => None,
        ("help", None) => Some(Command::Help),
        ("new" | "clear", None) => Some(Command::New),
        ("resume", id) => Some(Command::Resume(id.unwrap_or("last"))),
        ("sessions", None) => Some(Command::Sessions),
        ("model", id) => Some(Command::Model(id)),
        ("config", None) => Some(Command::Config),
        ("exit" | "quit", None) => return Line::Exit,
        _ => None,
    };
    let known = [
        "help", "new", "clear", "resume", "sessions", "model", "config", "exit", "quit",
    ];
    match command {
        Some(command) => Line::Command(command),
        None if known.contains(&name) => {
            Line::Invalid(format!("wrong arguments for /{name}; see /help"))
        }
        None => Line::Invalid(format!(
            "unknown command /{name}; see /help (start with // to send a message that begins with /)"
        )),
    }
}

/// Open a saved session for this chat: same api, and tools if it used them.
/// `settings` (never the key) goes in its `resume` line.
pub fn resume(id: &str, settings: &Value) -> Result<Resumed, Box<dyn std::error::Error>> {
    let resumed = Session::resume(id)?;
    if resumed.start["api"] != settings["api"] {
        return Err("that session used a different api; history is native to one protocol".into());
    }
    if resumed.start["tools"] == true && settings["tools"] != true {
        return Err("that session used tools; resume it without --no-tools".into());
    }
    resumed.session.record("resume", settings.clone())?;
    Ok(resumed)
}

/// Run a command between turns. `Ok(Err(text))` is a failed command to show;
/// `Err` is a failed session log write, which stops the chat like in a turn.
pub fn command<C: MessagesClient>(
    agent: &mut Agent<C>,
    session: &mut Option<Session>,
    settings: &mut Value,
    line: &str,
    command: Command<'_>,
) -> io::Result<Result<String, String>> {
    if let Some(session) = session {
        session.record("command", json!({"text": line}))?;
    }
    Ok(match command {
        Command::Help => Ok(HELP.into()),
        Command::New => {
            if session.is_some() {
                match Session::create(settings.clone()) {
                    Ok(new) => *session = Some(new),
                    Err(error) => return Ok(Err(error.to_string())),
                }
            }
            agent.set_history(Vec::new());
            Ok(match session {
                Some(session) => format!("new session {}", session.id),
                None => "history cleared (sessions are off, so nothing is saved)".into(),
            })
        }
        Command::Resume(_) if session.is_none() => Err("/resume needs sessions = on".into()),
        Command::Resume(id) => resume(id, settings)
            .map(|resumed| {
                let text = format!(
                    "resumed {} ({} messages)",
                    resumed.session.id,
                    resumed.history.len()
                );
                agent.set_history(resumed.history);
                *session = Some(resumed.session);
                text
            })
            .map_err(|error| error.to_string()),
        Command::Sessions => Session::list(10)
            .map(|sessions| {
                let current = session.as_ref().map(|session| session.id.as_str());
                let lines: Vec<_> = sessions
                    .iter()
                    .map(|(id, first)| {
                        let mark = if Some(id.as_str()) == current {
                            "*"
                        } else {
                            " "
                        };
                        let first: String = first.chars().take(60).collect();
                        format!("{mark} {id}  {first}")
                    })
                    .collect();
                if lines.is_empty() {
                    "no saved sessions".into()
                } else {
                    lines.join("\n")
                }
            })
            .map_err(|error| error.to_string()),
        Command::Model(None) => Ok(format!("model {}", agent.model())),
        Command::Model(Some(model)) => {
            agent.set_model(model);
            settings["model"] = model.into();
            Ok(format!("model is now {model}"))
        }
        Command::Config => {
            let mut lines: Vec<_> = settings
                .as_object()
                .into_iter()
                .flatten()
                .map(|(key, value)| match value.as_str() {
                    Some(text) => format!("{key:<11}{text}"),
                    None => format!("{key:<11}{value}"),
                })
                .collect();
            lines.push(match session {
                Some(session) => format!("{:<11}{}", "session", session.id),
                None => format!("{:<11}not saved", "session"),
            });
            Ok(lines.join("\n"))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_tells_messages_commands_and_mistakes_apart() {
        assert_eq!(parse("  hello"), Line::Message("  hello"));
        assert_eq!(parse("//etc/hosts?"), Line::Message("/etc/hosts?"));
        assert_eq!(parse(" /help "), Line::Command(Command::Help));
        assert_eq!(parse("/clear"), Line::Command(Command::New));
        assert_eq!(parse("/resume"), Line::Command(Command::Resume("last")));
        assert_eq!(parse("/resume abc"), Line::Command(Command::Resume("abc")));
        assert_eq!(parse("/model"), Line::Command(Command::Model(None)));
        assert_eq!(
            parse("/model m2"),
            Line::Command(Command::Model(Some("m2")))
        );
        assert_eq!(parse("/quit"), Line::Exit);
        for (line, start) in [
            ("/help me", "wrong arguments for /help"),
            ("/model a b", "wrong arguments for /model"),
            ("/etc/hosts what is this", "unknown command /etc/hosts"),
            ("/", "unknown command /;"),
        ] {
            assert!(
                matches!(parse(line), Line::Invalid(text) if text.starts_with(start)),
                "{line}"
            );
        }
    }
}
