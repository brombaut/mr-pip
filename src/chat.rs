//! The frontend-neutral part of a chat (#45): how a turn starts and ends, and
//! how approvals reach the user. A frontend (today only the terminal) supplies
//! input, shows events, answers prompts and decides when to cancel; the rules
//! for history, the session log and approvals live here so every frontend gets
//! the same ones.
use crate::agent::{Agent, AgentEvent, MessagesClient};
use crate::api::{ApiError, MessagesResponse};
use crate::session::Session;
use crate::tools::{Approval, Cancellation, Confirmation, ToolEvent, ToolFuture, ToolOutcome};
use serde_json::json;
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
