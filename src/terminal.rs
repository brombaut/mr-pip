use crate::agent::{Agent, AgentEvent, MessagesClient};
use crate::api::{ApiError, ContentBlock};
use crate::line_editor::{Edit, Editor, Input, Key};
use crate::render::{
    ACCENT, CLEAR_LINE, DIM, RESET, SPINNER, Style, display_event, display_text, prompt_text,
    reply_text, running_label,
};
use crate::session::Session;
use crate::tools::{Approval, Cancellation, Confirmation, ToolEvent, ToolFuture, ToolOutcome};
use serde_json::json;
use std::cell::Cell;
use std::cell::RefCell;
use std::future::Future;
use std::io::{self, Write};
use std::time::{Duration, Instant};
use tokio::sync::{
    mpsc::{self, Receiver, Sender},
    oneshot,
};

/// A proposed action and where to send the user's answer. Dropping the answer
/// receiver (the tool's confirm future) invalidates the prompt.
pub type Prompt = (String, oneshot::Sender<Approval>);

/// Asks through `run_chat_with_prompts`, which owns the terminal and its input.
pub struct TerminalConfirmation(Sender<Prompt>);

impl TerminalConfirmation {
    pub fn new() -> (Self, Receiver<Prompt>) {
        let (sender, receiver) = mpsc::channel(1);
        (Self(sender), receiver)
    }
}

impl Confirmation for TerminalConfirmation {
    fn confirm(&self, action: String) -> ToolFuture<Approval> {
        let sender = self.0.clone();
        Box::pin(async move {
            let (reply, answer) = oneshot::channel();
            if sender.send((action, reply)).await.is_err() {
                return Approval::Unavailable;
            }
            answer.await.unwrap_or(Approval::Unavailable)
        })
    }
}

/// Text-only/no-approval chat: any confirmation request is unavailable.
pub async fn run_chat<C: MessagesClient, W: Write, E: Write>(
    agent: &mut Agent<C>,
    input: &mut Receiver<io::Result<Input>>,
    output: &mut W,
    errors: &mut E,
    shutdown: impl Future<Output = ()>,
) -> io::Result<()> {
    let (_, mut prompts) = mpsc::channel(1);
    run_chat_with_prompts(
        agent,
        input,
        &mut prompts,
        output,
        errors,
        shutdown,
        Style::default(),
        None,
    )
    .await
}

/// Cancel input/inference promptly, but await active tool finalization before
/// shutdown. Never drop dispatch: cancellation does not roll back side effects.
/// Approval prompts read the same input, so only `y`/`yes` typed AFTER the prompt
/// appears approves; earlier type-ahead is discarded, never taken as an answer.
/// With a session, every event is also appended to its log as it happens (#41);
/// a failed log write stops the chat like a failed display write.
#[allow(clippy::too_many_arguments)]
pub async fn run_chat_with_prompts<C: MessagesClient, W: Write, E: Write>(
    agent: &mut Agent<C>,
    input: &mut Receiver<io::Result<Input>>,
    prompts: &mut Receiver<Prompt>,
    output: &mut W,
    errors: &mut E,
    shutdown: impl Future<Output = ()>,
    style: Style,
    mut session: Option<&mut Session>,
) -> io::Result<()> {
    tokio::pin!(shutdown);
    let mut session_tokens = 0;
    // Keystrokes (a terminal) are edited here; whole lines (pipes) pass through.
    let mut editor = Editor::default();
    let mut input_open = true;
    loop {
        write!(output, "{}You:{} ", style.paint(ACCENT), style.paint(RESET))?;
        output.flush()?;
        // Shows anything typed while the last turn ran.
        editor.forget_screen();
        if !editor.is_empty() {
            editor.draw(output)?;
        }
        let line = loop {
            let item = tokio::select! {
                biased;
                _ = &mut shutdown => None,
                item = input.recv() => item,
            };
            let key = match item.transpose()? {
                Some(Input::Line(line)) => break Some(line),
                Some(Input::Key(key)) => key,
                None => break None,
            };
            match editor.key(key) {
                Edit::Submit(line) => {
                    writeln!(output)?;
                    break Some(line);
                }
                Edit::Eof => break None,
                Edit::Continue | Edit::Esc => editor.draw(output)?,
            }
        };
        let Some(line) = line else {
            writeln!(output)?;
            output.flush()?;
            return Ok(());
        };
        if line.trim().is_empty() {
            continue;
        }
        editor.remember(&line);
        if let Some(session) = session.as_deref_mut() {
            session.record("user", json!({"text": line}))?;
        }
        let committed = agent.history().len();
        let cancellation = Cancellation::default();
        let mut display_error = None;
        let started = Instant::now();
        // (spinner on screen, its label) and this turn's (input, output) tokens.
        let spinner = Cell::new((false, "thinking"));
        let tokens = Cell::new((0, 0));
        // Whether bash or edit_file ran (or may have) this turn: decides if an
        // Esc-cancelled turn must stay in history (#40, option B).
        let changed = Cell::new(false);
        let mut escaped = false;
        let (response, interrupted) = {
            // Events (while the turn is polled) and prompts (while it waits on an
            // answer) take turns writing; neither borrow outlives its statement.
            let terminal = RefCell::new((&mut *output, &mut *errors, session.as_deref_mut()));
            let mut events = |event: AgentEvent<'_>| {
                let (output, errors, session) = &mut *terminal.borrow_mut();
                let (shown, _) = spinner.get();
                match &event {
                    AgentEvent::Request(_) => spinner.set((shown, "thinking")),
                    AgentEvent::Response(reply) => {
                        let (input, output) = tokens.get();
                        tokens.set((
                            input + reply.usage.input_tokens,
                            output + reply.usage.output_tokens,
                        ));
                    }
                    AgentEvent::Tool(ToolEvent::Requested(call)) => {
                        spinner.set((shown, running_label(&call.name)));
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
                // Anything printed replaces the spinner line; the next tick redraws it.
                let printed = !matches!(event, AgentEvent::Request(_) | AgentEvent::Response(_));
                let cleared = if shown && printed {
                    spinner.set((false, spinner.get().1));
                    write!(errors, "{CLEAR_LINE}")
                } else {
                    Ok(())
                };
                let logged = match session {
                    Some(session) => session.record_event(&event),
                    None => Ok(()),
                };
                if display_error.is_none()
                    && let Err(error) = logged
                        .and(cleared)
                        .and_then(|()| display_event(event, style, *output, *errors))
                {
                    display_error = Some(error);
                    cancellation.cancel();
                }
            };
            let turn =
                agent.send_message_with_events(line.clone(), cancellation.clone(), &mut events);
            tokio::pin!(turn);
            let mut interrupted = false;
            let tick = Duration::from_millis(100);
            let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + tick, tick);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut frame = 0;
            loop {
                tokio::select! {
                    biased;
                    _ = &mut shutdown, if !interrupted => {
                        // Keep awaiting cleanup AND the atomic history commit.
                        cancellation.cancel();
                        interrupted = true;
                    }
                    response = &mut turn => break (response, interrupted),
                    // Keys typed mid-turn edit the next message, unseen until its prompt.
                    item = input.recv(), if input_open && style.tty && !interrupted => match item {
                        // Esc cancels the turn (#40); unlike Ctrl-C, mrpip keeps running.
                        Some(Ok(Input::Key(Key::Esc))) => {
                            if !escaped {
                                escaped = true;
                                cancellation.cancel();
                                spinner.set((spinner.get().0, "cancelling"));
                            }
                        }
                        Some(Ok(Input::Key(Key::Enter | Key::Eof))) => {}
                        Some(Ok(Input::Key(key))) => {
                            editor.key(key);
                        }
                        Some(Ok(Input::Line(_))) => {}
                        Some(Err(_)) | None => input_open = false,
                    },
                    _ = ticker.tick(), if style.tty && !interrupted => {
                        let (_, errors, _) = &mut *terminal.borrow_mut();
                        frame += 1;
                        write!(
                            errors,
                            "{CLEAR_LINE}{}{} {}… {:.1}s{}",
                            style.paint(DIM),
                            SPINNER[frame % SPINNER.len()],
                            spinner.get().1,
                            started.elapsed().as_secs_f32(),
                            style.paint(RESET)
                        )?;
                        errors.flush()?;
                        spinner.set((true, spinner.get().1));
                    }
                    Some((action, mut reply)) = prompts.recv() => {
                        if interrupted || reply.is_closed() {
                            continue;
                        }
                        let mut discarded = 0;
                        while input.try_recv().is_ok() {
                            discarded += 1;
                        }
                        {
                            let (_, errors, _) = &mut *terminal.borrow_mut();
                            if spinner.get().0 {
                                spinner.set((false, spinner.get().1));
                                write!(errors, "{CLEAR_LINE}")?;
                            }
                            if discarded > 0 {
                                writeln!(errors, "(discarded {discarded} line(s) typed before this prompt)")?;
                            }
                            write!(errors, "{}", prompt_text(&action, style.color))?;
                            errors.flush()?;
                        }
                        // A fresh editor: nothing typed before the prompt can answer it.
                        let answer = async {
                            let mut answer = Editor::default();
                            loop {
                                let key = match input.recv().await {
                                    Some(Ok(Input::Line(line))) => return Some(line),
                                    Some(Ok(Input::Key(key))) => key,
                                    _ => return None,
                                };
                                let (_, errors, _) = &mut *terminal.borrow_mut();
                                match answer.key(key) {
                                    Edit::Submit(line) => {
                                        let _ = writeln!(errors);
                                        return Some(line);
                                    }
                                    // Esc denies (#40); it can never approve.
                                    Edit::Esc => {
                                        let _ = writeln!(errors);
                                        return Some(String::new());
                                    }
                                    Edit::Eof => return None,
                                    Edit::Continue => {
                                        let _ = answer.draw(*errors);
                                    }
                                }
                            }
                        };
                        let approval = tokio::select! {
                            biased;
                            _ = &mut shutdown => {
                                cancellation.cancel();
                                interrupted = true;
                                Approval::Cancelled
                            }
                            // The tool stopped waiting: this prompt can no longer approve anything.
                            _ = reply.closed() => Approval::Cancelled,
                            line = answer => match line {
                                Some(line) if matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes") => Approval::Approved,
                                Some(_) => Approval::Denied,
                                None => Approval::Unavailable,
                            },
                        };
                        {
                            let (_, errors, session) = &mut *terminal.borrow_mut();
                            if let Some(session) = session {
                                session.record_approval(&action, approval)?;
                            }
                            if approval != Approval::Approved {
                                writeln!(errors, "not approved")?;
                            }
                        }
                        let _ = reply.send(approval);
                    }
                }
            }
        };
        let cancelled = escaped && !interrupted && matches!(response, Err(ApiError::Cancelled));
        if cancelled && !changed.get() {
            // Nothing changed outside the conversation: take the turn back whole.
            agent.truncate_history(committed);
        }
        if let Some(session) = session.as_deref_mut() {
            let (status, error) = match (&response, interrupted) {
                (_, true) => ("interrupted", None),
                _ if cancelled => ("cancelled", None),
                (Ok(_), false) => ("ok", None),
                (Err(error), false) => ("error", Some(error.to_string())),
            };
            session.record(
                "turn",
                json!({"status": status, "error": error, "messages": &agent.history()[committed..]}),
            )?;
        }
        if let Some(error) = display_error {
            return Err(error);
        }
        if spinner.get().0 {
            write!(errors, "{CLEAR_LINE}")?;
        }
        if cancelled {
            // The message goes back in the input line, replacing anything typed meanwhile.
            editor.set(&line);
            if changed.get() {
                writeln!(
                    errors,
                    "cancelled; kept in history because bash or edit_file already ran, so the model knows what changed"
                )?;
            } else {
                writeln!(errors, "cancelled; your message is back in the input line")?;
            }
            errors.flush()?;
            continue;
        }
        if interrupted {
            writeln!(errors, "interrupted: {}", ApiError::Cancelled)?;
            errors.flush()?;
            writeln!(output)?;
            output.flush()?;
            return Ok(());
        }
        match response {
            Ok(response) => {
                let mut visible_text = false;
                for block in &response.content {
                    if let ContentBlock::Text(block) = block {
                        writeln!(
                            output,
                            "{}Assistant:{} {}",
                            style.paint(ACCENT),
                            style.paint(RESET),
                            reply_text(style, &block.text)
                        )?;
                        visible_text |= !block.text.is_empty();
                    }
                }
                output.flush()?;
                if !visible_text {
                    writeln!(errors, "warning: response contained no visible text")?;
                    errors.flush()?;
                }
                if response.stop_reason.as_deref() == Some("max_tokens") {
                    writeln!(errors, "warning: response truncated (max_tokens reached)")?;
                    errors.flush()?;
                }
            }
            Err(error) => {
                writeln!(errors, "error: {}", display_text(&error.to_string()))?;
                errors.flush()?;
            }
        }
        if style.tty {
            // A segment footer: this turn's tokens and time, then a blank line.
            let (input, output) = tokens.get();
            session_tokens += input + output;
            writeln!(
                errors,
                "{}{input} in · {output} out · {:.1}s · {session_tokens} tokens this session{}\n",
                style.paint(DIM),
                started.elapsed().as_secs_f32(),
                style.paint(RESET)
            )?;
            errors.flush()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{ApiError, MessagesRequest, MessagesResponse};
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::future::pending;
    use std::rc::Rc;
    use tokio::sync::oneshot;

    enum Step {
        Reply(Result<MessagesResponse, ApiError>),
        Pending {
            started: oneshot::Sender<()>,
            dropped: Rc<Cell<bool>>,
        },
    }

    #[derive(Clone)]
    struct FakeClient {
        steps: Rc<RefCell<VecDeque<Step>>>,
        requests: Rc<RefCell<Vec<MessagesRequest>>>,
    }

    impl FakeClient {
        fn new(steps: impl IntoIterator<Item = Step>) -> Self {
            Self {
                steps: Rc::new(RefCell::new(steps.into_iter().collect())),
                requests: Rc::new(RefCell::new(Vec::new())),
            }
        }
    }

    struct DropFlag(Rc<Cell<bool>>);

    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }

    impl MessagesClient for FakeClient {
        async fn create_message(
            &self,
            request: &MessagesRequest,
        ) -> Result<MessagesResponse, ApiError> {
            self.requests.borrow_mut().push(request.clone());
            let step = self
                .steps
                .borrow_mut()
                .pop_front()
                .expect("unexpected API call");
            match step {
                Step::Reply(reply) => reply,
                Step::Pending { started, dropped } => {
                    let _guard = DropFlag(dropped);
                    let _ = started.send(());
                    pending().await
                }
            }
        }
    }

    fn reply(content: serde_json::Value, stop_reason: &str) -> Step {
        Step::Reply(Ok(serde_json::from_value(serde_json::json!({
            "id": "msg_test", "type": "message", "role": "assistant",
            "model": "test", "content": content, "stop_reason": stop_reason,
            "usage": { "input_tokens": 1, "output_tokens": 1 }
        }))
        .unwrap()))
    }

    fn text_reply(text: &str) -> Step {
        reply(
            serde_json::json!([{ "type": "text", "text": text }]),
            "end_turn",
        )
    }

    fn input(lines: &[&str]) -> Receiver<io::Result<Input>> {
        let (sender, receiver) = mpsc::channel(lines.len().max(1));
        for line in lines {
            sender.try_send(Ok(Input::from(*line))).unwrap();
        }
        receiver
    }

    #[tokio::test]
    async fn replies_and_errors_are_display_sanitized_without_changing_history() {
        let text = "hello\u{1b}[2J\u{1b}]52;c;payload\u{7}\rspoof\u{9b}31m";
        let client = FakeClient::new([
            text_reply(text),
            Step::Reply(Err(ApiError::Http {
                status: reqwest::StatusCode::BAD_REQUEST,
                request_id: Some("req\u{1b}[2J".into()),
                error_type: Some("api_error\u{9b}31m".into()),
                message: "failure\u{1b}]52;c;payload\u{7}".into(),
            })),
        ]);
        let mut agent = Agent::new(client, "test", 100);
        let (mut output, mut errors) = (Vec::new(), Vec::new());
        run_chat(
            &mut agent,
            &mut input(&["hello", "failure"]),
            &mut output,
            &mut errors,
            pending(),
        )
        .await
        .unwrap();
        for displayed in [
            String::from_utf8(output).unwrap(),
            String::from_utf8(errors).unwrap(),
        ] {
            assert!(
                displayed
                    .chars()
                    .all(|c| !c.is_control() || c == '\n' || c == '\t')
            );
            assert!(displayed.contains('\u{fffd}'));
        }
        assert_eq!(agent.history().len(), 2);
        assert!(
            matches!(&agent.history()[1].content[0], ContentBlock::Text(block) if block.text == text)
        );
    }

    #[tokio::test]
    async fn eof_prints_flushed_prompt_and_newline() {
        let mut agent = Agent::new(FakeClient::new([]), "test", 100);
        let mut output = Vec::new();
        run_chat(
            &mut agent,
            &mut input(&[]),
            &mut output,
            &mut Vec::new(),
            pending(),
        )
        .await
        .unwrap();
        assert_eq!(output, b"You: \n");
        assert!(agent.history().is_empty());
    }

    #[tokio::test]
    async fn blank_input_is_skipped_without_api_calls() {
        let client = FakeClient::new([]);
        let mut agent = Agent::new(client.clone(), "test", 100);
        let mut output = Vec::new();
        run_chat(
            &mut agent,
            &mut input(&["", "  \t"]),
            &mut output,
            &mut Vec::new(),
            pending(),
        )
        .await
        .unwrap();
        assert_eq!(output, b"You: You: You: \n");
        assert!(client.requests.borrow().is_empty());
    }

    #[tokio::test]
    async fn several_turns_preserve_text_and_history_without_duplicate_blocks() {
        let first = reply(
            serde_json::json!([
                { "type": "thinking", "thinking": "private", "signature": "secret" },
                { "type": "text", "text": "first" },
                { "type": "text", "text": "second" }
            ]),
            "end_turn",
        );
        let client = FakeClient::new([first, text_reply("third")]);
        let mut agent = Agent::new(client.clone(), "test", 100);
        let (mut output, mut errors) = (Vec::new(), Vec::new());
        run_chat(
            &mut agent,
            &mut input(&["  hello  ", "again"]),
            &mut output,
            &mut errors,
            pending(),
        )
        .await
        .unwrap();
        assert_eq!(
            output,
            b"You: Assistant: first\nAssistant: second\nYou: Assistant: third\nYou: \n"
        );
        assert!(errors.is_empty());
        assert_eq!(agent.history().len(), 4);
        assert!(matches!(
            &agent.history()[1].content[0],
            ContentBlock::Other(_)
        ));
        let requests = client.requests.borrow();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].messages.len(), 3);
        assert!(
            matches!(&requests[0].messages[0].content[0], ContentBlock::Text(block) if block.text == "  hello  ")
        );
    }

    #[tokio::test]
    async fn api_error_is_reported_once_and_next_turn_succeeds() {
        let client = FakeClient::new([
            Step::Reply(Err(ApiError::InvalidResponse("test failure"))),
            text_reply("recovered"),
        ]);
        let mut agent = Agent::new(client.clone(), "test", 100);
        let (mut output, mut errors) = (Vec::new(), Vec::new());
        run_chat(
            &mut agent,
            &mut input(&["failed", "next"]),
            &mut output,
            &mut errors,
            pending(),
        )
        .await
        .unwrap();
        assert_eq!(errors, b"error: invalid model API response: test failure\n");
        assert_eq!(output, b"You: You: Assistant: recovered\nYou: \n");
        assert_eq!(client.requests.borrow().len(), 2);
        assert_eq!(client.requests.borrow()[1].messages.len(), 1);
        assert_eq!(agent.history().len(), 2);
    }

    #[tokio::test]
    async fn nontext_and_truncated_responses_warn_without_exposing_thinking() {
        let client = FakeClient::new([reply(
            serde_json::json!([
                { "type": "thinking", "thinking": "private", "signature": "secret" }
            ]),
            "max_tokens",
        )]);
        let mut agent = Agent::new(client, "test", 100);
        let (mut output, mut errors) = (Vec::new(), Vec::new());
        run_chat(
            &mut agent,
            &mut input(&["hello"]),
            &mut output,
            &mut errors,
            pending(),
        )
        .await
        .unwrap();
        assert_eq!(output, b"You: You: \n");
        assert_eq!(errors, b"warning: response contained no visible text\nwarning: response truncated (max_tokens reached)\n");
        assert_eq!(agent.history().len(), 2);
    }

    #[tokio::test]
    async fn cancellation_interrupts_waiting_for_input() {
        let (_sender, mut input) = mpsc::channel(1);
        let mut agent = Agent::new(FakeClient::new([]), "test", 100);
        let mut output = Vec::new();
        // Yield once to ensure the input branch is actually pending first.
        let shutdown = async { tokio::task::yield_now().await };
        run_chat(
            &mut agent,
            &mut input,
            &mut output,
            &mut Vec::new(),
            shutdown,
        )
        .await
        .unwrap();
        assert_eq!(output, b"You: \n");
        assert!(agent.history().is_empty());
    }

    #[tokio::test]
    async fn cancellation_wins_over_already_queued_input() {
        let mut agent = Agent::new(FakeClient::new([]), "test", 100);
        let mut output = Vec::new();
        run_chat(
            &mut agent,
            &mut input(&["ignored"]),
            &mut output,
            &mut Vec::new(),
            async {},
        )
        .await
        .unwrap();
        assert_eq!(output, b"You: \n");
        assert!(agent.history().is_empty());
    }

    #[tokio::test]
    async fn cancellation_drops_pending_request_without_changing_history() {
        let (started, received) = oneshot::channel();
        let dropped = Rc::new(Cell::new(false));
        let client = FakeClient::new([
            text_reply("committed"),
            Step::Pending {
                started,
                dropped: dropped.clone(),
            },
        ]);
        let mut agent = Agent::new(client.clone(), "test", 100);
        let mut output = Vec::new();
        run_chat(
            &mut agent,
            &mut input(&["first", "cancelled"]),
            &mut output,
            &mut Vec::new(),
            async {
                received.await.unwrap();
            },
        )
        .await
        .unwrap();
        assert!(dropped.get());
        assert_eq!(agent.history().len(), 2);
        assert_eq!(client.requests.borrow().len(), 2);
        assert_eq!(output, b"You: Assistant: committed\nYou: \n");
    }

    #[tokio::test]
    async fn input_error_propagates() {
        let (sender, mut input) = mpsc::channel(1);
        sender
            .try_send(Err(io::Error::other("read failed")))
            .unwrap();
        let mut agent = Agent::new(FakeClient::new([]), "test", 100);
        let error = run_chat(
            &mut agent,
            &mut input,
            &mut Vec::new(),
            &mut Vec::new(),
            pending(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "read failed");
    }

    struct FailingWriter {
        fail_flush: bool,
    }

    impl Write for FailingWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.fail_flush {
                Ok(bytes.len())
            } else {
                Err(io::Error::other("write failed"))
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other("flush failed"))
        }
    }

    #[tokio::test]
    async fn output_write_and_flush_failures_propagate() {
        for fail_flush in [false, true] {
            let mut agent = Agent::new(FakeClient::new([]), "test", 100);
            let error = run_chat(
                &mut agent,
                &mut input(&[]),
                &mut FailingWriter { fail_flush },
                &mut Vec::new(),
                pending(),
            )
            .await
            .unwrap_err();
            assert_eq!(
                error.to_string(),
                if fail_flush {
                    "flush failed"
                } else {
                    "write failed"
                }
            );
        }
    }

    #[tokio::test]
    async fn error_writer_failure_propagates() {
        let client = FakeClient::new([Step::Reply(Err(ApiError::InvalidResponse("failure")))]);
        let mut agent = Agent::new(client, "test", 100);
        let error = run_chat(
            &mut agent,
            &mut input(&["hello"]),
            &mut Vec::new(),
            &mut FailingWriter { fail_flush: false },
            pending(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "write failed");
    }
}
