use crate::agent::{Agent, AgentEvent, MessagesClient};
use crate::api::{ApiError, ContentBlock};
use crate::line_editor::{Edit, Editor, Input, Key};
use crate::session::Session;
use crate::tools::{Approval, Cancellation, Confirmation, ToolEvent, ToolFuture, ToolOutcome};
use serde_json::json;
use std::cell::Cell;
use std::cell::RefCell;
use std::future::Future;
use std::io::{self, BufRead, Write};
use std::time::{Duration, Instant};
use tokio::sync::{
    mpsc::{self, Receiver, Sender},
    oneshot,
};

/// How chat output looks. `tty` (stdin, stdout and stderr are all terminals)
/// adds the spinner and per-turn token line; `color` (a tty without `NO_COLOR`)
/// adds ANSI styling. Both off is the plain, pipe-friendly output scripts use.
#[derive(Clone, Copy, Default)]
pub struct Style {
    pub verbose: bool,
    pub tty: bool,
    pub color: bool,
}

const ACCENT: &str = "\x1b[1;38;5;208m";
const DIM: &str = "\x1b[2m";
const RESET: &str = "\x1b[0m";
/// Back to column 0 and erase the line: removes the spinner.
const CLEAR_LINE: &str = "\r\x1b[2K";
const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

impl Style {
    fn paint(&self, code: &'static str) -> &'static str {
        if self.color { code } else { "" }
    }
}

/// Pip, the orange tabby (#39), as half-block pixel art: two pixel rows per text
/// row. O orange, D dark stripe, K eyes, P pink, W cream; anything else is empty.
const PIP: [&str; 18] = [
    "..................",
    ".O..........O.....",
    ".OO........OO.....",
    ".OPO.DDDD.OPO.....",
    ".OOOOODDOOOOO.....",
    "OOOOOOOOOOOOOO....",
    "ODKKKOOOOKKKDO....",
    "OOOOOWPPWOOOOO....",
    "DOOOOWWWWOOOOD....",
    ".OOOOOWWOOOOO.....",
    "...OOOWWOOO.......",
    "..OODWWWWDOO......",
    "..OOWWWWWWOO....O.",
    ".ODOWWWWWWODO...OO",
    ".OOOWWWWWWOOO....O",
    ".ODOOWWWWOODO....O",
    ".OOOOOOOOOOOOOOOOO",
    "..WWO.OOOO.OWW....",
];

/// Without color the pixel art means nothing, so plain ASCII stands in.
const PIP_ASCII: [&str; 5] = [
    r"   /\_/\",
    r"  ( -.- )",
    r"   > ^ <",
    r"  /     \",
    r" (  | |  )~",
];

/// The start screen: Pip beside `info` lines. Shown once, only on a terminal.
pub fn banner(color: bool, info: &[String]) -> String {
    let art: Vec<String> = if color {
        let pixel = |c: u8| match c {
            b'O' => Some(208),
            b'D' => Some(166),
            b'K' => Some(235),
            b'P' => Some(211),
            b'W' => Some(223),
            _ => None,
        };
        PIP.chunks(2)
            .map(|rows| {
                let mut line = String::new();
                for (top, bottom) in rows[0].bytes().zip(rows[1].bytes()) {
                    line += &match (pixel(top), pixel(bottom)) {
                        (None, None) => format!("{RESET} "),
                        (Some(t), None) => format!("{RESET}\x1b[38;5;{t}m▀"),
                        (None, Some(b)) => format!("{RESET}\x1b[38;5;{b}m▄"),
                        (Some(t), Some(b)) => format!("\x1b[38;5;{t};48;5;{b}m▀"),
                    };
                }
                line + RESET
            })
            .collect()
    } else {
        PIP_ASCII.iter().map(|line| format!("{line:<12}")).collect()
    };
    // Info starts a third of the way down, beside the face.
    let offset = art.len() / 3;
    let mut text = String::new();
    for (row, line) in art.iter().enumerate() {
        text += line;
        if let Some(info) = row.checked_sub(offset).and_then(|i| info.get(i)) {
            text += "   ";
            text += info;
        }
        text += "\n";
    }
    text
}

/// Reply text, neutralized first; with color, light markdown styling on top.
fn reply_text(style: Style, text: &str) -> String {
    let text = display_text(text);
    if style.color { markdown(&text) } else { text }
}

/// Headings, bullets, `**bold**`, `` `code` `` and fenced blocks. Markers for
/// bold and code are dropped; everything else is kept as written.
/// ponytail: no nesting, tables, links or emphasis with `_`/`*`.
fn markdown(text: &str) -> String {
    const CODE: &str = "\x1b[38;5;180m";
    let mut out = Vec::new();
    let mut fenced = false;
    for line in text.split('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            fenced = !fenced;
            out.push(format!("{DIM}{line}{RESET}"));
            continue;
        }
        if fenced {
            out.push(format!("{CODE}{line}{RESET}"));
            continue;
        }
        if let Some(title) = trimmed.strip_prefix('#') {
            out.push(format!(
                "{ACCENT}{}{RESET}",
                title.trim_start_matches('#').trim_start()
            ));
            continue;
        }
        let indent = &line[..line.len() - trimmed.len()];
        let body = match trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            Some(rest) => format!("{indent}• {rest}"),
            None => line.to_owned(),
        };
        let (mut styled, mut bold, mut code) = (String::new(), false, false);
        let mut rest = body.as_str();
        while let Some(c) = rest.chars().next() {
            if !code && rest.starts_with("**") {
                bold = !bold;
                styled += if bold { "\x1b[1m" } else { "\x1b[22m" };
                rest = &rest[2..];
            } else if c == '`' {
                code = !code;
                styled += if code { CODE } else { "\x1b[39m" };
                rest = &rest[1..];
            } else {
                styled.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
        if bold || code {
            styled += RESET;
        }
        out.push(styled);
    }
    out.join("\n")
}

/// Spinner label while a tool runs; unknown names are not echoed.
fn running_label(name: &str) -> &'static str {
    match name {
        "read_file" => "running read_file",
        "list_files" => "running list_files",
        "code_search" => "running code_search",
        "bash" => "running bash",
        "edit_file" => "running edit_file",
        _ => "running a tool",
    }
}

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

/// Read blocking terminal input without making Tokio wait for stdin at shutdown.
/// The detached thread exits on EOF, an input error, or a closed receiver. If it
/// is blocked reading stdin, process exit (rather than runtime shutdown) ends it.
pub fn spawn_input<R: BufRead + Send + 'static>(
    mut reader: R,
) -> io::Result<Receiver<io::Result<Input>>> {
    let (sender, receiver) = mpsc::channel(1);
    std::thread::Builder::new()
        .name("terminal-input".into())
        .spawn(move || {
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        if line.ends_with('\n') {
                            line.pop();
                            if line.ends_with('\r') {
                                line.pop();
                            }
                        }
                        if sender.blocking_send(Ok(Input::Line(line))).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = sender.blocking_send(Err(error));
                        break;
                    }
                }
            }
        })?;
    Ok(receiver)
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

/// A display allowlist, not a transcript: unknown inputs, result values, error
/// messages and interruption reasons can contain private content and stay hidden.
/// `verbose` is the explicit opt-in that lifts the allowlist: it adds raw tool
/// inputs and outcomes (JSON, one line each) and request/response metadata.
fn display_event(
    event: AgentEvent<'_>,
    style: Style,
    output: &mut impl Write,
    errors: &mut impl Write,
) -> io::Result<()> {
    if style.verbose {
        // JSON keeps each record on one line; display_text neutralizes controls.
        let line = match &event {
            AgentEvent::AssistantText(_) => None,
            AgentEvent::Request(messages) => {
                Some(format!("api request ({messages} history messages)"))
            }
            AgentEvent::Response(reply) => Some(format!(
                "api response (stop_reason={}, input_tokens={}, output_tokens={}, blocks={})",
                reply.stop_reason.as_deref().unwrap_or("none"),
                reply.usage.input_tokens,
                reply.usage.output_tokens,
                reply.content.len()
            )),
            AgentEvent::Tool(ToolEvent::Requested(call)) => Some(format!(
                "tool input {}",
                json!({"name": call.name, "call_id": call.call_id, "arguments": call.arguments})
            )),
            AgentEvent::Tool(ToolEvent::Finished(call, outcome)) => Some(format!(
                "tool output {}",
                json!({"call_id": call.call_id, "outcome": outcome})
            )),
        };
        if let Some(line) = line {
            writeln!(errors, "verbose: {}", display_text(&line))?;
        }
    }
    match event {
        AgentEvent::Request(_) | AgentEvent::Response(_) => Ok(()),
        AgentEvent::AssistantText(text) => {
            writeln!(
                output,
                "{}Assistant:{} {}",
                style.paint(ACCENT),
                style.paint(RESET),
                reply_text(style, text)
            )?;
            output.flush()
        }
        AgentEvent::Tool(ToolEvent::Requested(call)) => {
            write!(errors, "{}", style.paint(DIM))?;
            let name = match call.name.as_str() {
                "read_file" | "list_files" | "bash" | "edit_file" | "code_search" => {
                    call.name.as_str()
                }
                _ => "[unrecognized tool]",
            };
            write!(errors, "tool: {name}")?;
            if matches!(call.name.as_str(), "read_file" | "list_files" | "edit_file") {
                let input = serde_json::from_str::<serde_json::Value>(&call.arguments).ok();
                let path = input.as_ref().and_then(|input| input.get("path"));
                match path {
                    Some(serde_json::Value::String(path)) => {
                        // JSON quoting keeps even newline/tab paths on one line.
                        write!(
                            errors,
                            " path={}",
                            serde_json::Value::String(display_text(path))
                        )?;
                    }
                    None if call.name == "list_files"
                        && input.as_ref().is_some_and(|v| v.is_object()) =>
                    {
                        write!(errors, " path=\".\"")?;
                    }
                    _ => write!(errors, " path=[invalid or unavailable]")?,
                }
            } else {
                write!(errors, " inputs=[redacted]")?;
            }
            writeln!(errors, "{}", style.paint(RESET))?;
            errors.flush()
        }
        AgentEvent::Tool(ToolEvent::Finished(call, outcome)) => {
            write!(errors, "{}", style.paint(DIM))?;
            match outcome {
                ToolOutcome::Success { output } => {
                    write!(errors, "result: ok")?;
                    match call.name.as_str() {
                        "bash" => write!(errors, " (exit_code=0)")?,
                        "read_file" => {
                            if let Some(content) = output.get("content").and_then(|v| v.as_str()) {
                                write!(errors, " ({} bytes)", content.len())?;
                            }
                        }
                        "code_search" => {
                            if let Some(count) = output.get("match_count").and_then(|v| v.as_u64())
                            {
                                write!(errors, " ({count} matching lines)")?;
                            }
                        }
                        "list_files" => {
                            if let Some(entries) = output.get("entries").and_then(|v| v.as_array())
                            {
                                write!(errors, " ({} entries)", entries.len())?;
                            }
                        }
                        _ => {}
                    }
                    writeln!(errors)?;
                }
                ToolOutcome::Failed { output } => {
                    // Numbers only: streams can contain anything.
                    let number = |key| output.get(key).and_then(|v| v.as_i64());
                    match (number("exit_code"), number("signal")) {
                        (Some(code), _) => writeln!(errors, "result: failed (exit_code={code})")?,
                        (None, Some(signal)) => {
                            writeln!(errors, "result: failed (signal={signal})")?
                        }
                        (None, None) => writeln!(errors, "result: failed")?,
                    }
                }
                ToolOutcome::Error { .. } => {
                    writeln!(errors, "error: tool failed (details withheld)")?
                }
                ToolOutcome::Rejected { .. } => {
                    writeln!(errors, "result: rejected (details withheld)")?
                }
                ToolOutcome::Interrupted {
                    reason,
                    side_effects_uncertain,
                    ..
                } => {
                    let status = if reason == "cancelled; not executed" {
                        "cancelled; not executed"
                    } else {
                        "interrupted"
                    };
                    writeln!(
                        errors,
                        "result: {status} (side_effects_uncertain={side_effects_uncertain})"
                    )?;
                }
            }
            write!(errors, "{}", style.paint(RESET))?;
            errors.flush()
        }
    }
}

/// The approval prompt is the safety boundary, so nothing in it may be invisible,
/// reordered, or scrolled away unnoticed (#36). Unlike `display_text`, this also
/// neutralizes tabs and Unicode format characters (zero-width, bidi controls),
/// prefixes every line so blank runs stay visible, and states the exact size.
/// With `color`, edit_file diff lines are tinted after neutralization, so color
/// never hides or alters a character.
fn prompt_text(action: &str, color: bool) -> String {
    let hidden = |c: char| {
        (c.is_control() && c != '\n')
            || matches!(c,
                '\u{ad}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}'
                | '\u{8e2}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206f}' | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}' | '\u{110bd}' | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0001}' | '\u{e0020}'..='\u{e007f}')
    };
    let mut text = String::from("confirm:\n");
    let mut replaced = false;
    let diff = color && action.starts_with("edit_file ");
    for (index, line) in action.split('\n').enumerate() {
        text.push_str("  | ");
        let tint = match line.as_bytes().first() {
            _ if !diff || index == 0 => "",
            Some(b'-') => "\x1b[31m",
            Some(b'+') => "\x1b[32m",
            _ => "",
        };
        text.push_str(tint);
        for c in line.chars() {
            replaced |= hidden(c);
            text.push(if hidden(c) { '\u{fffd}' } else { c });
        }
        if !tint.is_empty() {
            text.push_str(RESET);
        }
        text.push('\n');
    }
    let lines = action.split('\n').count();
    let note = if replaced {
        "; contains control/invisible characters, shown as \u{fffd}"
    } else {
        ""
    };
    text + &format!(
        "approve the {lines}-line, {}-byte request above{note}? [y/N] ",
        action.len()
    )
}

/// Model/provider text is untrusted terminal output. Keep normal formatting,
/// but neutralize ESC, OSC/CSI introducers, carriage returns, and other controls.
/// This changes display only; conversation blocks remain untouched.
fn display_text(text: &str) -> String {
    text.chars()
        .map(|character| {
            if character.is_control() && character != '\n' && character != '\t' {
                '\u{fffd}'
            } else {
                character
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{ApiError, MessagesRequest, MessagesResponse};
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::future::pending;
    use std::io::{Cursor, Read};
    use std::rc::Rc;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::Duration;
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn input_preserves_spaces_and_strips_crlf_or_lf() {
        let mut input = spawn_input(Cursor::new(b"  hello  \r\nworld\n\n".to_vec())).unwrap();
        assert_eq!(
            input.recv().await.unwrap().unwrap(),
            Input::from("  hello  ")
        );
        assert_eq!(input.recv().await.unwrap().unwrap(), Input::from("world"));
        assert_eq!(input.recv().await.unwrap().unwrap(), Input::from(""));
        assert!(input.recv().await.is_none());
    }

    #[tokio::test]
    async fn input_delivers_final_line_without_newline() {
        let mut input = spawn_input(Cursor::new(b"last line".to_vec())).unwrap();
        assert_eq!(
            input.recv().await.unwrap().unwrap(),
            Input::from("last line")
        );
        assert!(input.recv().await.is_none());
    }

    struct BrokenReader(Arc<AtomicUsize>);

    impl Read for BrokenReader {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            unreachable!()
        }
    }

    impl BufRead for BrokenReader {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(io::Error::other("input failed"))
        }

        fn consume(&mut self, _: usize) {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn input_sends_one_error_then_closes() {
        let reads = Arc::new(AtomicUsize::new(0));
        let mut input = spawn_input(BrokenReader(reads.clone())).unwrap();
        assert_eq!(
            input.recv().await.unwrap().unwrap_err().to_string(),
            "input failed"
        );
        assert!(input.recv().await.is_none());
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }

    struct ObservedReader {
        data: Cursor<Vec<u8>>,
        reads: std::sync::mpsc::Sender<()>,
    }

    impl Read for ObservedReader {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.data.read(buffer)
        }
    }

    impl BufRead for ObservedReader {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            self.data.fill_buf()
        }

        fn consume(&mut self, amount: usize) {
            self.data.consume(amount);
        }

        fn read_line(&mut self, line: &mut String) -> io::Result<usize> {
            let result = self.data.read_line(line);
            let _ = self.reads.send(());
            result
        }
    }

    #[tokio::test]
    async fn input_queue_has_one_slot_and_applies_backpressure() {
        let (reads, observed) = std::sync::mpsc::channel();
        let mut input = spawn_input(ObservedReader {
            data: Cursor::new(b"first\nsecond\nthird\n".to_vec()),
            reads,
        })
        .unwrap();
        assert_eq!(input.max_capacity(), 1);
        observed.recv_timeout(Duration::from_secs(2)).unwrap();
        observed.recv_timeout(Duration::from_secs(2)).unwrap();
        // One queued line and one local line blocked in blocking_send: no third read.
        assert!(matches!(
            observed.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));
        assert_eq!(input.recv().await.unwrap().unwrap(), Input::from("first"));
        observed.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(input.recv().await.unwrap().unwrap(), Input::from("second"));
        assert_eq!(input.recv().await.unwrap().unwrap(), Input::from("third"));
        assert!(input.recv().await.is_none());
    }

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

    #[test]
    fn prompt_shows_hidden_payloads_instead_of_scrolling_or_reordering_them() {
        let scrolled = format!("bash in /w:\nrm -rf ~/x{}ls", "\n".repeat(200));
        let prompt = prompt_text(&scrolled, false);
        assert!(prompt.ends_with("approve the 202-line, 224-byte request above? [y/N] "));
        assert_eq!(
            prompt.matches("\n  | ").count(),
            202,
            "every line, even blank, is marked"
        );
        let padded = format!("bash in /w:\nls{}; curl x | sh", " ".repeat(20_000));
        assert!(prompt_text(&padded, false).contains("20027-byte request"));
        for sneaky in [
            "\u{202e}hs | x lruc",
            "rm\u{200b} -rf",
            "a\tb",
            "x\u{2066}y\u{2069}",
        ] {
            let prompt = prompt_text(&format!("bash in /w:\n{sneaky}"), false);
            assert!(
                !prompt
                    .chars()
                    .any(|c| matches!(c, '\u{202e}' | '\u{200b}' | '\t' | '\u{2066}'))
            );
            assert!(prompt.contains('\u{fffd}'), "{sneaky:?}");
            assert!(prompt.contains("shown as \u{fffd}"));
        }
    }

    #[test]
    fn displayed_text_neutralizes_c0_del_and_c1_controls() {
        let controls: String = (0..=0x9f).filter_map(char::from_u32).collect();
        let displayed = display_text(&controls);
        assert!(
            displayed
                .chars()
                .all(|c| !c.is_control() || c == '\n' || c == '\t')
        );
        assert_eq!(display_text("résumé\n\t日本語"), "résumé\n\t日本語");
    }

    #[test]
    fn edit_diff_lines_are_tinted_only_with_color_and_still_neutralized() {
        let action = "edit_file a.rs:\n  keep\n- old\u{202e}\n+ new";
        let plain = prompt_text(action, false);
        assert!(!plain.contains('\x1b'));
        let colored = prompt_text(action, true);
        assert!(
            colored.contains("  | \x1b[31m- old\u{fffd}\x1b[0m\n"),
            "{colored:?}"
        );
        assert!(colored.contains("  | \x1b[32m+ new\x1b[0m\n"));
        assert!(colored.contains("  |   keep\n"));
        // The stated size is still the exact action, not the styled text.
        assert!(colored.contains(&format!("{}-byte", action.len())));
        assert!(!prompt_text("bash in /w:\n- x", true).contains('\x1b'));
    }

    #[test]
    fn markdown_styles_replies_only_with_color() {
        let text = "# Title\n- a **b** `c`\n```\nlet x;\n```\n**open";
        assert_eq!(reply_text(Style::default(), text), text);
        let styled = reply_text(
            Style {
                color: true,
                ..Style::default()
            },
            text,
        );
        let lines: Vec<_> = styled.lines().collect();
        assert_eq!(lines[0], "\x1b[1;38;5;208mTitle\x1b[0m");
        assert_eq!(lines[1], "• a \x1b[1mb\x1b[22m \x1b[38;5;180mc\x1b[39m");
        assert_eq!(lines[3], "\x1b[38;5;180mlet x;\x1b[0m");
        assert_eq!(lines[5], "\x1b[1mopen\x1b[0m");
        // Controls in the reply are still neutralized before any styling.
        assert!(
            !reply_text(
                Style {
                    color: true,
                    ..Style::default()
                },
                "a\x1b[2Jb"
            )
            .contains("\x1b[2J")
        );
    }

    #[test]
    fn banner_puts_info_beside_pip_and_is_plain_without_color() {
        let info = ["Mr. Pip v1".to_string(), "model      m".to_string()];
        let plain = banner(false, &info);
        assert!(!plain.contains('\x1b'));
        assert_eq!(plain.lines().count(), PIP_ASCII.len());
        assert!(plain.lines().nth(1).unwrap().ends_with("   Mr. Pip v1"));
        let colored = banner(true, &info);
        assert_eq!(colored.lines().count(), PIP.len() / 2);
        assert!(colored.lines().nth(3).unwrap().ends_with("   Mr. Pip v1"));
        assert!(colored.contains("\x1b[38;5;208m"));
    }

    #[test]
    fn verbose_shows_raw_tool_data_and_api_metadata_one_line_each() {
        use crate::tools::ToolCall;
        let call = ToolCall {
            call_id: "c1".into(),
            name: "bash".into(),
            arguments: json!({"command": "echo a\nb\u{1b}[2J"}).to_string(),
        };
        let outcome = ToolOutcome::Success {
            output: json!({"stdout": "line1\nline2\u{7}"}),
        };
        let reply: MessagesResponse = serde_json::from_value(json!({
            "id": "r", "type": "message", "role": "assistant", "model": "m",
            "content": [{"type": "text", "text": "private-reply-text"}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 12, "output_tokens": 3}
        }))
        .unwrap();
        let events = || {
            [
                AgentEvent::Request(4),
                AgentEvent::Response(&reply),
                AgentEvent::Tool(ToolEvent::Requested(&call)),
                AgentEvent::Tool(ToolEvent::Finished(&call, &outcome)),
            ]
        };
        let (mut out, mut quiet) = (Vec::new(), Vec::new());
        for event in events() {
            display_event(event, Style::default(), &mut out, &mut quiet).unwrap();
        }
        let quiet = String::from_utf8(quiet).unwrap();
        assert!(!quiet.contains("verbose"), "{quiet}");
        assert!(!quiet.contains("echo"), "{quiet}");

        let mut loud = Vec::new();
        for event in events() {
            display_event(
                event,
                Style {
                    verbose: true,
                    ..Style::default()
                },
                &mut out,
                &mut loud,
            )
            .unwrap();
        }
        assert!(out.is_empty());
        let loud = String::from_utf8(loud).unwrap();
        let verbose: Vec<_> = loud
            .lines()
            .filter(|l| l.starts_with("verbose: "))
            .collect();
        assert_eq!(verbose.len(), 4, "{loud}");
        assert_eq!(verbose[0], "verbose: api request (4 history messages)");
        assert_eq!(
            verbose[1],
            "verbose: api response (stop_reason=end_turn, input_tokens=12, output_tokens=3, blocks=1)"
        );
        assert!(verbose[2].contains(r#"echo a\\nb\\u001b[2J"#), "{loud}");
        assert!(verbose[3].contains(r#"line1\nline2\u0007"#), "{loud}");
        assert!(!loud.contains('\u{1b}') && !loud.contains('\u{7}'));
        // Reply text is printed by the chat loop, not duplicated here.
        assert!(!loud.contains("private-reply-text"));
        // The normal redacted lines still appear alongside.
        assert!(loud.contains("tool: bash inputs=[redacted]"));
    }

    #[test]
    fn tool_display_allowlists_paths_counts_and_status_never_private_values() {
        use crate::tools::ToolCall;
        use serde_json::json;
        let controls: String = (0..=0x9f)
            .filter_map(char::from_u32)
            .filter(|c| c.is_control())
            .collect();
        let mut call = ToolCall {
            call_id: "private-call-id".into(), name: "read_file".into(),
            arguments: json!({"path":format!("src/{controls}file.rs"), "secret-key":"private-argument", "content":"private-input-content"}).to_string(),
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        display_event(
            AgentEvent::Tool(ToolEvent::Requested(&call)),
            Style::default(),
            &mut out,
            &mut err,
        )
        .unwrap();
        let success = ToolOutcome::Success {
            output: json!({"content":"private-file-content", "token":"private-output"}),
        };
        display_event(
            AgentEvent::Tool(ToolEvent::Finished(&call, &success)),
            Style::default(),
            &mut out,
            &mut err,
        )
        .unwrap();
        for outcome in [
            ToolOutcome::Error {
                message: "private-error\u{1b}[2J".into(),
            },
            ToolOutcome::Rejected {
                reason: "private-denial".into(),
            },
            ToolOutcome::Interrupted {
                output: json!("private-partial"),
                reason: "private-reason".into(),
                side_effects_uncertain: true,
            },
        ] {
            display_event(
                AgentEvent::Tool(ToolEvent::Finished(&call, &outcome)),
                Style::default(),
                &mut out,
                &mut err,
            )
            .unwrap();
        }
        for name in ["bash", "edit_file", "code_search", "private-tool\u{1b}"] {
            call.name = name.into();
            call.arguments = json!({"path":"shown-write-path", "command":"echo private-shell-token", "old_str":"private-old-content", "new_str":"private-new-content", "token":"private-credential"}).to_string();
            display_event(
                AgentEvent::Tool(ToolEvent::Requested(&call)),
                Style::default(),
                &mut out,
                &mut err,
            )
            .unwrap();
            display_event(
                AgentEvent::Tool(ToolEvent::Finished(&call, &success)),
                Style::default(),
                &mut out,
                &mut err,
            )
            .unwrap();
        }
        call.name = "list_files".into();
        call.arguments = "{}".into();
        display_event(
            AgentEvent::Tool(ToolEvent::Requested(&call)),
            Style::default(),
            &mut out,
            &mut err,
        )
        .unwrap();
        display_event(
            AgentEvent::Tool(ToolEvent::Finished(
                &call,
                &ToolOutcome::Success {
                    output: json!({"entries":["private-listed-path"], "secret":"private-output"}),
                },
            )),
            Style::default(),
            &mut out,
            &mut err,
        )
        .unwrap();
        let err = String::from_utf8(err).unwrap();
        assert!(out.is_empty());
        assert!(!err.contains("private-"), "{err}");
        assert!(!err.contains("secret"));
        assert!(err.contains("tool: read_file path=\"src/"));
        assert!(err.contains("result: ok (20 bytes)"));
        assert!(err.contains("result: ok (1 entries)"));
        assert!(err.contains("tool: list_files path=\".\""));
        // Edit paths are shown (the prompt shows them too); contents never are.
        assert!(err.contains("tool: edit_file path=\"shown-write-path\""));
        assert!(err.contains("tool: bash inputs=[redacted]"));
        assert_eq!(err.matches("shown-write-path").count(), 1);
        assert!(err.contains("error: tool failed (details withheld)"));
        assert!(err.contains("result: rejected (details withheld)"));
        assert!(err.contains("result: interrupted (side_effects_uncertain=true)"));
        assert!(err.chars().all(|c| !c.is_control() || c == '\n'));
        assert_eq!(
            err.lines().count(),
            15,
            "each event occupies exactly one line"
        );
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
