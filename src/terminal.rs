//! The terminal frontend: reads lines or keystrokes, draws the spinner and
//! prompts, and prints replies. Turn and approval rules come from `chat`.
use crate::agent::{Agent, AgentEvent, ModelClient};
use crate::api::{ApiError, output_text};
use crate::chat::{self, Ask, Ending, Line, Outcome, Prompt, Stats};
use crate::explorer::{Explorer, Step};
use crate::guard;
use crate::line_editor::{Edit, Editor, Input, Key};
use crate::render::{
    CLEAR_LIVE, CLEAR_SCREEN, COMMAND, DIM, PLAIN, RESET, ReplyStream, SPINNER, Style, USER,
    approval_heading, banner, display_event, display_text, height, help_text, live_prompt,
    prompt_text, rule, running_label, short_path, status_bar, width,
};
use crate::session::Session;
use crate::skills;
use crate::tools::{Approval, Cancellation, ToolEvent};
use crate::view::{View, clip, queued_rows};
use serde_json::Value;
use std::cell::Cell;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::{Duration, Instant};
use tokio::signal::unix::Signal;
use tokio::sync::mpsc::{self, Receiver};

/// How the chat looks, where it is saved (#41) if anywhere, and the settings
/// (never the key) that `/config` shows and `/new`/`/resume` record (#44).
/// Commands can replace `session`; it holds the current one when the chat ends.
#[derive(Default)]
pub struct ChatOptions {
    pub style: Style,
    pub session: Option<Session>,
    pub settings: Value,
    /// What `/usage` and `/tools` report (#47).
    pub stats: Stats,
    /// Ctrl-C on a terminal (#79): at the prompt the first clears the input and
    /// a second in a row exits; during a turn one still interrupts and exits.
    /// Without it (pipes, tests) `shutdown` alone ends the chat.
    pub interrupts: Option<Signal>,
    /// On a terminal, every tool call prints in full (#119) instead of a short
    /// live view and a summary line. Ctrl-O changes it; `--verbose` starts with it.
    pub detail: bool,
    /// Rereads `~/.mrpip/config` between turns when it changes (#87).
    pub reload: Option<chat::Reload>,
    /// The start screen's info lines; when set, `/new` clears the screen and
    /// redraws it with the new session (#95). Empty off a terminal.
    pub banner: Vec<String>,
    /// Set by `/crew <name>` (#133), or a `/resume` of a session on another
    /// crew: the chat ends so the caller can rebuild on that config (`None`:
    /// the top of the file) and carry on.
    pub switch: Option<Option<String>>,
}

/// The start screen's info after `/new`: the session line names the new
/// session (a resumed one included); the other lines are as at startup.
fn fresh_banner(info: &[String], session: Option<&str>) -> Vec<String> {
    let line = |line: &String| match session {
        Some(id) if line.starts_with("session ") || line.starts_with("resumed ") => {
            format!("session    {id}")
        }
        _ => line.clone(),
    };
    info.iter().map(line).collect()
}

/// The crew under the banner (#128), a dim row each and a blank line after;
/// nothing without a crew.
pub fn roster<C: ModelClient>(agent: &Agent<C>, style: Style) -> String {
    let (dim, reset) = (style.paint(DIM), style.paint(RESET));
    let rows: String = chat::roster(agent)
        .iter()
        .map(|row| clip(&display_text(&format!("  {row}")), width()))
        .map(|row| format!("{dim}{row}{reset}\n"))
        .collect();
    match rows.is_empty() {
        true => rows,
        false => rows + "\n",
    }
}

/// How long a tool's line is held back (#94) before it prints anyway.
const HOLD: Duration = Duration::from_millis(300);

/// A tool's `tool:` line, held back on a terminal (#94), and the crew member
/// whose it is: an approval prompt from the same asker that follows shows the
/// same action, so it replaces the line. Anything else printed first lets it
/// out, as does the tool running past `HOLD`.
type Held = RefCell<Option<(Instant, Option<String>, Vec<u8>)>>;

fn release(held: &Held, errors: &mut impl Write) -> io::Result<()> {
    match held.take() {
        Some((_, _, line)) => {
            errors.write_all(&line)?;
            errors.flush()
        }
        None => Ok(()),
    }
}

/// Erases the live region, if it is on screen: what prints next takes its
/// place and the next tick redraws it below.
fn wipe(
    spinner: &Cell<(bool, &'static str)>,
    live_rows: &Cell<usize>,
    errors: &mut impl Write,
) -> io::Result<()> {
    let (shown, label) = spinner.get();
    if shown {
        spinner.set((false, label));
        write!(errors, "{}{CLEAR_LIVE}", up(live_rows.get()))?;
    }
    Ok(())
}

/// Ctrl-O (#119): from now on every tool call prints in full, starting with
/// this turn's so far (or the last one's), or only the short view is shown.
fn toggle_detail(
    detail: &Cell<bool>,
    hidden: &RefCell<Vec<u8>>,
    style: Style,
    errors: &mut impl Write,
) -> io::Result<()> {
    detail.set(!detail.get());
    errors.write_all(&hidden.take())?;
    let note = match detail.get() {
        true => "every tool call is shown from here on (ctrl+o hides them)",
        false => "tool calls are summed up from here on (ctrl+o shows them)",
    };
    writeln!(errors, "{}  {note}{}", style.paint(DIM), style.paint(RESET))?;
    errors.flush()
}

/// Status bar hints (#53), by what keys do right now.
const IDLE_HINT: &str = "/help for commands";
const LEAVING_HINT: &str = "ctrl+c again to exit";
const BUSY_HINT: &str = "enter to queue · ctrl+enter to steer · ctrl+o for detail";
const APPROVAL_HINT: &str = "y/n · esc to cancel";

/// The status bar's lines: where (model, workspace or tools off, session),
/// then how much (tokens and context share).
/// The command inside a bash approval (`bash in <workspace>:\n<command>`).
fn bash_command(action: &str) -> Option<&str> {
    let (_, command) = action.strip_prefix("bash in ")?.split_once(":\n")?;
    Some(command)
}

/// Why `action` asks despite the flag `auto`, if it does. --purr (#69): the
/// guard's reason to ask about a bash command; --dangerously-purr (#113): its
/// short list of catastrophes; a file in the home directory that may hold
/// credentials asks under --purr (#150). A repeated call (#141) asks whatever the flag.
fn asks_first(auto: Option<&str>, action: &str) -> Option<String> {
    match (auto, bash_command(action)) {
        _ if action.starts_with("repeat (") => {
            Some("the same tool call, again and again".to_owned())
        }
        (Some("--purr"), Some(command)) => guard::guard(command),
        (Some("--purr"), None) => crate::workspace::credentials(action),
        (Some(_), Some(command)) => guard::floor(command),
        _ => None,
    }
}

fn status_items<C: ModelClient>(agent: &Agent<C>, options: &ChatOptions) -> [String; 2] {
    let settings = &options.settings;
    let mut place = vec![agent.model().to_owned()];
    match settings["workspace"].as_str() {
        Some(path) if settings["tools"] == true => place.push(short_path(Path::new(path))),
        _ => place.push("tools off".into()),
    }
    if let Some(session) = &options.session {
        place.push(session.id.clone());
    }
    [
        place.join(" · "),
        options.stats.brief(settings["context_window"].as_u64()),
    ]
}

/// What the status bar suggests under the input box: the commands Tab would
/// complete (#80), the first being the one it inserts, or the `usual` hint.
fn box_hint(editor: &Editor, usual: &str) -> String {
    let names = chat::completions(&editor.text(), &editor.skills);
    if editor.leaving() {
        return LEAVING_HINT.into();
    }
    // The ghost text already shows the only match (#89).
    if names.is_empty() || (names.len() == 1 && editor.shows_ghost()) {
        return usual.into();
    }
    // ponytail: the bar drops a hint that doesn't fit, so only the first few.
    let shown: Vec<_> = names
        .iter()
        .take(4)
        // `/model`, or a skill's bare name after `/skill `.
        .map(|name| name.rsplit(' ').next().unwrap_or(name))
        .collect();
    let more = if names.len() > shown.len() {
        " …"
    } else {
        ""
    };
    format!("tab: {}{more}", shown.join(" "))
}

/// A key at the chat input. Tab takes the first suggested command (#80), with
/// a space after it ready for arguments; with no suggestion it does nothing.
fn edit(editor: &mut Editor, key: Key) -> Edit {
    if key == Key::Tab
        && let Some(line) = chat::completions(&editor.text(), &editor.skills).first()
    {
        editor.set(&format!("{line} "));
    }
    editor.key(key)
}

/// The most rows the view may take: what the rest of the live region leaves
/// on a short screen, half of a tall one.
fn view_limit() -> usize {
    height().saturating_sub(10).min(height() / 2)
}

/// The chat input box (#53): a rule, the wrapped prompt line, a rule, the bar.
/// `above` is the rows over the box (the spinner and the crew while a turn
/// runs; none when empty) and `hint` what the bar says when no command is being completed.
fn draw_box(
    editor: &mut Editor,
    output: &mut impl Write,
    style: Style,
    prompt: &str,
    items: &[String; 2],
    (above, hint): (&str, &str),
) -> io::Result<()> {
    let (width, mut rule) = (width(), rule(style, width()));
    // The rest of the first command Tab would insert, dim after the cursor (#89).
    let text = editor.text();
    let ghost = match chat::completions(&text, &editor.skills).first() {
        Some(line) if style.color => line[text.len()..].to_owned(),
        _ => String::new(),
    };
    editor.ghost = (ghost, style.paint(DIM), style.paint(RESET));
    let bar = status_bar(style, items, &box_hint(editor, hint), width);
    // The empty last row is the bottom margin.
    let bottom = format!("{rule}\n{bar}\n");
    if !above.is_empty() {
        rule = format!("{above}\n{rule}");
    }
    // A known `/command` is colored as it is typed (#81); without color the
    // slash alone marks it.
    editor.mark = (
        chat::command_len(&editor.text()),
        style.paint(COMMAND),
        style.paint(PLAIN),
    );
    // "> " is two columns; its color codes take none.
    editor.draw_box(output, &rule, prompt, 2, width, &bottom)
}

/// The box at the prompt: only the goals (#123) above it.
fn draw_idle<C: ModelClient>(
    editor: &mut Editor,
    output: &mut impl Write,
    prompt: &str,
    agent: &Agent<C>,
    options: &ChatOptions,
) -> io::Result<()> {
    let view = View::new(agent.goals());
    let goals = view.rows(options.style, width(), view_limit()).join("\n");
    let items = status_items(agent, options);
    let above = (&*goals, IDLE_HINT);
    draw_box(editor, output, options.style, prompt, &items, above)
}

/// The message as it stays in scrollback: a plain `> ` line where the box was.
/// Flushed now: stdout buffers past the newline, and stderr may print next.
fn echo(editor: &Editor, output: &mut impl Write, prompt: &str, line: &str) -> io::Result<()> {
    write!(output, "{}", up(editor.box_row()))?;
    // Later lines of a multi-line message line up after the `> `.
    let text = display_text(line).replace('\n', "\n  ");
    writeln!(output, "{CLEAR_LIVE}{prompt}{text}")?;
    output.flush()
}

/// Cursor up `rows` rows (none for zero).
fn up(rows: usize) -> String {
    if rows == 0 {
        String::new()
    } else {
        format!("\x1b[{rows}A")
    }
}

/// Resolves each time the signal arrives; never without one.
async fn signalled(signal: &mut Option<Signal>) {
    match signal {
        Some(signal) => {
            signal.recv().await;
        }
        None => std::future::pending().await,
    }
}

/// Runs an explorer (#97) full screen until it closes: `None` when input
/// ends or the chat shuts down. The alternate screen leaves the chat and its
/// scrollback as they were; Ctrl-C closes it, like Esc from the list.
async fn explore<E: Write>(
    explorer: &mut Explorer,
    input: &mut Receiver<io::Result<Input>>,
    errors: &mut E,
    color: bool,
    signals: (&mut Option<Signal>, &mut Option<Signal>),
    mut shutdown: Pin<&mut impl Future<Output = ()>>,
) -> io::Result<Option<Step>> {
    let (interrupts, winch) = signals;
    write!(errors, "\x1b[?1049h\x1b[?25l")?;
    let step = async {
        loop {
            // The top and bottom rows are margins, as in the chat.
            let rows = explorer.render(width(), height().saturating_sub(2).max(1), color);
            write!(errors, "\x1b[H\x1b[2J\r\n{}\n", rows.join("\n"))?;
            errors.flush()?;
            let key = tokio::select! {
                biased;
                _ = &mut shutdown => return Ok(None),
                _ = signalled(interrupts) => return Ok(Some(Step::Close)),
                // Redrawn for the new size, at the same place.
                _ = signalled(winch) => continue,
                item = input.recv() => match item.transpose()? {
                    Some(Input::Key(key)) => key,
                    // Pasted text means nothing here.
                    Some(_) => continue,
                    None => return Ok(None),
                },
            };
            match explorer.key(key) {
                Step::Stay => {}
                step => return io::Result::Ok(Some(step)),
            }
        }
    }
    .await;
    write!(errors, "\r\x1b[?25h\x1b[?1049l")?;
    errors.flush()?;
    step
}

/// Text-only/no-approval chat: any confirmation request is unavailable.
pub async fn run_chat<C: ModelClient, W: Write, E: Write>(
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
        &mut ChatOptions::default(),
    )
    .await
}

/// Cancel input/inference promptly, but await active tool finalization before
/// shutdown. Never drop dispatch: cancellation does not roll back side effects.
/// Approval prompts read the same input, so only `y`/`yes` typed AFTER the prompt
/// appears approves; earlier type-ahead is discarded, never taken as an answer.
/// A failed session log write stops the chat like a failed display write.
pub async fn run_chat_with_prompts<C: ModelClient, W: Write, E: Write>(
    agent: &mut Agent<C>,
    input: &mut Receiver<io::Result<Input>>,
    prompts: &mut Receiver<Prompt>,
    output: &mut W,
    errors: &mut E,
    shutdown: impl Future<Output = ()>,
    options: &mut ChatOptions,
) -> io::Result<()> {
    let style = options.style;
    tokio::pin!(shutdown);
    // The live region (#53): only on a terminal does anything sit below the cursor.
    let mut interrupts = options.interrupts.take();
    let mut winch = if style.tty {
        use tokio::signal::unix::{SignalKind, signal};
        Some(signal(SignalKind::window_change())?)
    } else {
        None
    };
    // Keystrokes (a terminal) are edited here; whole lines (pipes) pass through.
    let mut editor = Editor::default();
    let workspace = options.settings["workspace"].as_str().map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    // Messages entered while a turn ran (#82), oldest first. Each starts by
    // itself when the turn before it ends. Approval prompts never read it.
    let mut queue: VecDeque<String> = VecDeque::new();
    let mut input_open = true;
    let mut first = true;
    // Whether tool calls print in full (#119), and the lines that didn't
    // since the last turn started, for when the user asks.
    let detail = Cell::new(options.detail);
    let hidden: RefCell<Vec<u8>> = RefCell::default();
    let prompt = format!("{}>{} ", style.paint(USER), style.paint(RESET));
    loop {
        let queued = queue.pop_front();
        // Read fresh, so a skill added mid-session completes and runs too.
        if let Some(workspace) = &workspace {
            editor.skills = skills::names(workspace, home.as_deref());
        }
        if style.tty {
            // A blank line between whatever came last and the next prompt.
            if !first {
                writeln!(output)?;
            }
            editor.forget_screen();
            match &queued {
                // No box: the queued message is shown as if just entered.
                Some(line) => echo(&editor, output, &prompt, line)?,
                // Shows anything typed while the last turn ran.
                None => draw_idle(&mut editor, output, &prompt, agent, options)?,
            }
        } else {
            write!(output, "You: ")?;
            output.flush()?;
        }
        first = false;
        let line = if queued.is_some() {
            queued
        } else {
            loop {
                let item = tokio::select! {
                    biased;
                    _ = &mut shutdown => None,
                    _ = signalled(&mut interrupts) => {
                        if editor.interrupt() {
                            break None;
                        }
                        draw_idle(&mut editor, output, &prompt, agent, options)?;
                        continue;
                    }
                    _ = signalled(&mut winch) => {
                        // Rewrap the box for the new width.
                        draw_idle(&mut editor, output, &prompt, agent, options)?;
                        continue;
                    }
                    item = input.recv() => item,
                };
                let edited = match item.transpose()? {
                    Some(Input::Line(line)) => break Some(line),
                    Some(Input::Key(Key::Detail)) => {
                        write!(output, "{}{CLEAR_LIVE}", up(editor.box_row()))?;
                        output.flush()?;
                        toggle_detail(&detail, &hidden, style, errors)?;
                        editor.forget_screen();
                        Edit::Continue
                    }
                    Some(Input::Key(key)) => edit(&mut editor, key),
                    Some(Input::Paste(text)) => {
                        editor.paste(&text);
                        Edit::Continue
                    }
                    None => break None,
                };
                match edited {
                    Edit::Submit(line) => {
                        echo(&editor, output, &prompt, &line)?;
                        break Some(line);
                    }
                    Edit::Eof => break None,
                    Edit::Continue | Edit::Esc => {
                        draw_idle(&mut editor, output, &prompt, agent, options)?;
                    }
                }
            }
        };
        let Some(line) = line else {
            if style.tty {
                // Leave the screen as it was before the box.
                write!(output, "{}{CLEAR_LIVE}", up(editor.box_row()))?;
            } else {
                writeln!(output)?;
            }
            output.flush()?;
            return Ok(());
        };
        if line.trim().is_empty() {
            continue;
        }
        editor.remember(&line);
        if let Some(reload) = &mut options.reload {
            let session = options.session.as_ref();
            let notes = reload
                .check(agent, &mut options.settings, &mut options.stats, session)
                .await?;
            for note in notes {
                writeln!(errors, "{}", display_text(&note))?;
            }
        }
        let skill_message;
        let ask = match chat::parse(&line, &editor.skills) {
            Line::Message(text) => Ask::Message(text),
            Line::Skill(name, task) => {
                let found = match &workspace {
                    Some(workspace) => skills::find(workspace, home.as_deref(), name),
                    None => Err(
                        "skills need tools (they live in the workspace and ~/.agents/skills)"
                            .into(),
                    ),
                };
                match found {
                    Ok(skill) => {
                        skill_message = skills::message(&skill, task);
                        Ask::Message(&skill_message)
                    }
                    Err(error) => {
                        writeln!(errors, "error: {}", display_text(&error))?;
                        errors.flush()?;
                        continue;
                    }
                }
            }
            // On a terminal these open the explorer; elsewhere they print.
            Line::Command(command @ (chat::Command::Skills | chat::Command::Memory))
                if style.tty && workspace.is_some() =>
            {
                let workspace = workspace.as_deref().unwrap_or(Path::new("."));
                let mut explorer = match command {
                    chat::Command::Skills => Explorer::skills(workspace, home.as_deref()),
                    _ => Explorer::memory(workspace, home.as_deref()),
                };
                let signals = (&mut interrupts, &mut winch);
                match explore(
                    &mut explorer,
                    input,
                    errors,
                    style.color,
                    signals,
                    shutdown.as_mut(),
                )
                .await?
                {
                    Some(_) => {}
                    None => return Ok(()),
                }
                continue;
            }
            // `/model` on a terminal: pick a model, then who gets it; the picks
            // run as `/model [member] <id>`, typed. Elsewhere it prints.
            Line::Command(chat::Command::Model(None)) if style.tty => {
                let models = match agent.models().await {
                    Ok(models) => models,
                    Err(error) => {
                        writeln!(
                            errors,
                            "couldn't list models: {error}; /model <id> still works"
                        )?;
                        errors.flush()?;
                        continue;
                    }
                };
                let mut pick_model = Explorer::models(models, agent.model());
                loop {
                    let signals = (&mut interrupts, &mut winch);
                    let model = match explore(
                        &mut pick_model,
                        input,
                        errors,
                        style.color,
                        signals,
                        shutdown.as_mut(),
                    )
                    .await?
                    {
                        Some(Step::Pick(model)) => model,
                        Some(_) => break,
                        None => return Ok(()),
                    };
                    let members = chat::members(agent)
                        .into_iter()
                        .map(|(name, on, ..)| (name.to_owned(), on))
                        .collect();
                    let mut pick_member = Explorer::members(&model, members);
                    let signals = (&mut interrupts, &mut winch);
                    match explore(
                        &mut pick_member,
                        input,
                        errors,
                        style.color,
                        signals,
                        shutdown.as_mut(),
                    )
                    .await?
                    {
                        Some(Step::Pick(member)) => {
                            queue.push_front(match member.as_str() {
                                "pip" => format!("/model {model}"),
                                member => format!("/model {member} {model}"),
                            });
                            break;
                        }
                        // Esc goes back to the models.
                        Some(_) => continue,
                        None => return Ok(()),
                    }
                }
                continue;
            }
            // On a terminal, a list to pick from (#133); the pick runs as
            // `/crew <name>`, typed. Elsewhere it prints.
            Line::Command(chat::Command::Crews) if style.tty => {
                let file = match crate::config::ConfigFile::load() {
                    Ok(file) => file,
                    Err(error) => {
                        writeln!(errors, "error: {error}")?;
                        errors.flush()?;
                        continue;
                    }
                };
                let active = options.settings["crew"].as_str();
                let active = active.unwrap_or(crate::config::DEFAULT_CREW);
                let mut explorer = Explorer::crews(chat::lineups(&file), active);
                let signals = (&mut interrupts, &mut winch);
                match explore(
                    &mut explorer,
                    input,
                    errors,
                    style.color,
                    signals,
                    shutdown.as_mut(),
                )
                .await?
                {
                    Some(Step::Pick(name)) if name != active => {
                        queue.push_front(format!("/crew {name}"));
                    }
                    Some(_) => {}
                    None => return Ok(()),
                }
                continue;
            }
            Line::Compact => Ask::Compact,
            Line::Exit => {
                // A terminal already ended the line on Enter, as after EOF.
                if !style.tty {
                    writeln!(output)?;
                }
                output.flush()?;
                return Ok(());
            }
            Line::Command(command) => {
                let ChatOptions {
                    session,
                    settings,
                    stats,
                    switch,
                    ..
                } = options;
                let help = matches!(command, chat::Command::Help);
                let new = matches!(command, chat::Command::New);
                let shown =
                    match chat::command(agent, session, stats, settings, &line, command, switch)
                        .await?
                    {
                        // A fresh start looks like one (#95): the banner, with
                        // the new session, at the top of a cleared screen.
                        Ok(_) if new && !options.banner.is_empty() => {
                            let info = fresh_banner(
                                &options.banner,
                                session.as_ref().map(|s| s.id.as_str()),
                            );
                            let screen = banner(style.color, &info) + "\n" + &roster(agent, style);
                            format!("{CLEAR_SCREEN}{}", screen.trim_end())
                        }
                        Ok(text) if help => help_text(style, &text),
                        Ok(text) => display_text(&text),
                        Err(error) => display_text(&format!("error: {error}")),
                    };
                writeln!(errors, "{shown}")?;
                errors.flush()?;
                if options.switch.is_some() {
                    return Ok(());
                }
                continue;
            }
            Line::Invalid(error) => {
                writeln!(errors, "error: {}", display_text(&error))?;
                errors.flush()?;
                continue;
            }
        };
        hidden.take();
        let before = agent.history().len();
        // The bar's usage follows each request as it is counted (#102).
        let items = RefCell::new(status_items(agent, options));
        let window = options.settings["context_window"].as_u64();
        let session = options.session.as_ref();
        // `--purr` or `--dangerously-purr`; otherwise approvals ask.
        let auto = match options.settings["approve"].as_str() {
            Some("guarded") => Some("--purr"),
            Some("all") => Some("--dangerously-purr"),
            _ => None,
        };
        let cancellation = Cancellation::default();
        // Ctrl+Enter mid-turn (#146): the turn takes these after a round.
        let steering = agent.steering();
        let started = Instant::now();
        // (live region on screen, the spinner's label). The region is the
        // spinner row, the input box and the bar, so the next message can be
        // typed and seen while the turn runs.
        let spinner = Cell::new((false, "thinking"));
        // Rows from the region's top down to the cursor, which sits in the box:
        // erasing the region starts by going back up them.
        let live_rows = Cell::new(0);
        let mut ending = Ending::Normal;
        // The reply being received, drawn as it arrives (#62).
        let stream = RefCell::new(ReplyStream::default());
        let held = Held::default();
        let view = RefCell::new(View::new(agent.goals()));
        let mut turn = {
            // Events (while the turn is polled) and prompts (while it waits on an
            // answer) take turns writing; neither borrow outlives its statement.
            let terminal = RefCell::new((&mut *output, &mut *errors));
            let mut events = |event: AgentEvent<'_>, stats: &Stats| {
                items.borrow_mut()[1] = stats.brief(window);
                let (output, errors) = &mut *terminal.borrow_mut();
                // The crew's rows (#120) stay until the next thing Mr. Pip does.
                if style.tty {
                    view.borrow_mut().event(&event);
                    if let AgentEvent::Request(_) = event {
                        let lines = view.borrow_mut().settle(style, width());
                        if !lines.is_empty() {
                            wipe(&spinner, &live_rows, errors)?;
                            release(&held, errors)?;
                            write!(errors, "{lines}")?;
                            errors.flush()?;
                        }
                    }
                }
                // Reply text: only what the stream has not drawn yet.
                let text = match &event {
                    AgentEvent::Request(_) => {
                        stream.take();
                        None
                    }
                    AgentEvent::TextDelta(delta) => Some(stream.borrow_mut().push(style, delta)),
                    AgentEvent::AssistantText(text) => {
                        Some(stream.borrow_mut().finish(style, text))
                    }
                    _ => None,
                };
                if let Some(text) = text {
                    // An empty delta leaves the spinner alone: no flicker per token.
                    if !text.is_empty() {
                        wipe(&spinner, &live_rows, errors)?;
                        release(&held, errors)?;
                        write!(errors, "{}", view.borrow_mut().settle(style, width()))?;
                        errors.flush()?;
                        write!(output, "{text}")?;
                        output.flush()?;
                    }
                    return Ok(());
                }
                match &event {
                    AgentEvent::Request(_) => spinner.set((spinner.get().0, "thinking")),
                    // #142: the wait and the error are in the log and `-v`.
                    AgentEvent::Retry { error, .. } => spinner.set((
                        spinner.get().0,
                        if error.contains("429") {
                            "rate limited · retrying"
                        } else {
                            "API error · retrying"
                        },
                    )),
                    AgentEvent::Tool(ToolEvent::Requested(call)) => {
                        spinner.set((spinner.get().0, running_label(&call.name)));
                    }
                    _ => {}
                }
                // With the detail hidden (#119) only failures print.
                let tool = match &event {
                    AgentEvent::Crew(_, inner) => matches!(inner, AgentEvent::Tool(_)),
                    event => matches!(event, AgentEvent::Tool(_)),
                };
                if tool && style.tty && !detail.get() {
                    let print = view.borrow_mut().tool(&event, style)?;
                    display_event(event, style, *output, &mut *hidden.borrow_mut())?;
                    // His own calls are summed up before the crew starts.
                    let mut lines = String::new();
                    if !print.is_empty()
                        || matches!(&event, AgentEvent::Tool(ToolEvent::Requested(call)) if call.name == "delegate")
                    {
                        lines = view.borrow_mut().settle(style, width());
                    }
                    if !lines.is_empty() || !print.is_empty() {
                        wipe(&spinner, &live_rows, errors)?;
                        write!(errors, "{lines}")?;
                        errors.write_all(&print)?;
                        errors.flush()?;
                    }
                    return Ok(());
                }
                // Anything printed replaces the spinner line; the next tick redraws it.
                let silent = |event: &AgentEvent<'_>| {
                    !matches!(
                        event,
                        AgentEvent::AssistantText(_)
                            | AgentEvent::Tool(_)
                            | AgentEvent::Steered(_)
                            | AgentEvent::Compacted { .. }
                    )
                };
                let quiet = match &event {
                    AgentEvent::Crew(_, inner) => !matches!(inner, AgentEvent::Tool(_)),
                    event => silent(event) && !matches!(event, AgentEvent::TextDelta(_)),
                };
                if !quiet {
                    wipe(&spinner, &live_rows, errors)?;
                }
                if quiet {
                    return display_event(event, style, *output, *errors);
                }
                release(&held, errors)?;
                let requested = match &event {
                    AgentEvent::Tool(ToolEvent::Requested(_)) => true,
                    AgentEvent::Crew(_, inner) => {
                        matches!(inner, AgentEvent::Tool(ToolEvent::Requested(_)))
                    }
                    _ => false,
                };
                if style.tty && requested {
                    let mut line = Vec::new();
                    display_event(event, style, *output, &mut line)?;
                    let asker = match event {
                        AgentEvent::Crew(label, _) => Some(label.to_owned()),
                        _ => None,
                    };
                    *held.borrow_mut() = Some((Instant::now(), asker, line));
                    return Ok(());
                }
                display_event(event, style, *output, *errors)
            };
            let turn = chat::turn(
                agent,
                session,
                &mut options.stats,
                ask,
                window,
                &cancellation,
                &mut events,
            );
            tokio::pin!(turn);
            let tick = Duration::from_millis(100);
            let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + tick, tick);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut frame = 0;
            // Spinner row, input box, bar; the cursor stays in the box.
            let draw_live =
                |editor: &mut Editor, errors: &mut E, frame: usize, queue: &VecDeque<String>| {
                    let (shown, label) = spinner.get();
                    if !shown {
                        // Whatever was printed since took the old region's place.
                        editor.forget_screen();
                    }
                    // Here, not on the bar, which drops a hint that doesn't fit:
                    // how to stop him is always on screen (#123).
                    let esc = match label {
                        "cancelling" => "",
                        _ => " · esc to cancel",
                    };
                    let line = format!(
                        "  {} {label}… {:.1}s{esc}",
                        SPINNER[frame % SPINNER.len()],
                        started.elapsed().as_secs_f32(),
                    );
                    let line = format!(
                        "{}{}{}",
                        style.paint(DIM),
                        clip(&line, width()),
                        style.paint(RESET)
                    );
                    let mut above = vec![line];
                    // What waits to be sent sits right above the box (#129).
                    let steered: Vec<String> = steering
                        .lock()
                        .expect("steering lock")
                        .iter()
                        .cloned()
                        .collect();
                    let waiting = queued_rows((&steered, queue), style, width(), view_limit());
                    let room = view_limit() - waiting.len();
                    above.extend(view.borrow().rows(style, width(), room));
                    above.extend(waiting);
                    let hint = match queue.len() {
                        0 => BUSY_HINT.to_owned(),
                        queued => format!("{queued} queued"),
                    };
                    draw_box(
                        editor,
                        errors,
                        style,
                        &prompt,
                        &items.borrow(),
                        (&above.join("\n"), &hint),
                    )?;
                    live_rows.set(editor.box_row());
                    spinner.set((true, label));
                    io::Result::Ok(())
                };
            loop {
                let interrupted = ending == Ending::Interrupted;
                tokio::select! {
                    biased;
                    _ = async {
                        tokio::select! {
                            _ = &mut shutdown => {}
                            _ = signalled(&mut interrupts) => {}
                        }
                    }, if !interrupted => {
                        // Keep awaiting cleanup AND the atomic history commit.
                        cancellation.cancel();
                        ending = Ending::Interrupted;
                    }
                    turn = &mut turn => break turn?,
                    // Keys typed mid-turn edit the next message in the box under
                    // the spinner; Enter queues it to start after this turn (#82).
                    item = input.recv(), if input_open && style.tty && !interrupted => match item {
                        // Esc cancels the turn (#40); unlike Ctrl-C, mrpip keeps running.
                        Some(Ok(Input::Key(Key::Esc))) => {
                            if ending == Ending::Normal {
                                ending = Ending::Cancelled;
                                cancellation.cancel();
                                spinner.set((spinner.get().0, "cancelling"));
                            }
                        }
                        Some(Ok(Input::Key(Key::Detail))) => {
                            let (_, errors) = &mut *terminal.borrow_mut();
                            wipe(&spinner, &live_rows, errors)?;
                            release(&held, errors)?;
                            view.borrow_mut().forget_tools();
                            toggle_detail(&detail, &hidden, style, errors)?;
                            draw_live(&mut editor, errors, frame, &queue)?;
                        }
                        // Ctrl+Enter steers this turn instead of waiting for it (#146).
                        Some(Ok(Input::Key(Key::Steer))) => {
                            if let Edit::Submit(line) = editor.key(Key::Steer)
                                && !line.trim().is_empty()
                            {
                                steering.lock().expect("steering lock").push_back(line);
                            }
                            let (_, errors) = &mut *terminal.borrow_mut();
                            draw_live(&mut editor, errors, frame, &queue)?;
                        }
                        Some(Ok(Input::Key(key))) => {
                            if let Edit::Submit(line) = edit(&mut editor, key)
                                && !line.trim().is_empty()
                            {
                                queue.push_back(line);
                            }
                            // Typing shows at once, not at the next tick.
                            let (_, errors) = &mut *terminal.borrow_mut();
                            draw_live(&mut editor, errors, frame, &queue)?;
                        }
                        Some(Ok(Input::Paste(text))) => {
                            editor.paste(&text);
                            let (_, errors) = &mut *terminal.borrow_mut();
                            draw_live(&mut editor, errors, frame, &queue)?;
                        }
                        Some(Ok(Input::Line(_))) => {}
                        Some(Err(_)) | None => input_open = false,
                    },
                    _ = ticker.tick(), if style.tty && !interrupted => {
                        let (_, errors) = &mut *terminal.borrow_mut();
                        frame += 1;
                        // A tool running a while shows what it is running.
                        if held.borrow().as_ref().is_some_and(|(at, _, _)| at.elapsed() > HOLD) {
                            wipe(&spinner, &live_rows, errors)?;
                            release(&held, errors)?;
                        }
                        draw_live(&mut editor, errors, frame, &queue)?;
                    }
                    Some(mut prompt) = prompts.recv() => {
                        if interrupted || prompt.is_closed() {
                            continue;
                        }
                        // The held line from the same asker is this action's: the
                        // block below shows it instead (#94). Another crew
                        // member's (#116) prints first.
                        if held.borrow().as_ref().is_some_and(|(_, asker, _)| *asker == prompt.agent) {
                            held.take();
                        }
                        let crew = prompt.agent.clone();
                        let crew = crew.as_deref().filter(|_| style.tty);
                        let (gutter, indent) = match (style.tty, crew) {
                            (_, Some(_)) => ("    ⎿ ", "    "),
                            (true, None) => ("  ⎿ ", "  "),
                            (false, None) => ("", ""),
                        };
                        // Mr. Pip's own notes and config ask nothing, with or without a flag.
                        let auto = auto.or(crate::workspace::own_files(&prompt.action).then_some("own files"));
                        let flagged = asks_first(auto, &prompt.action);
                        let quiet = style.tty && !detail.get();
                        if quiet {
                            let shown = crew.is_none() && (auto.is_none() || flagged.is_some());
                            view.borrow_mut().asked(&prompt.action, shown);
                        }
                        // Show the action, then approve it unasked. Type-ahead
                        // is kept: there is no question for it to answer.
                        // Notes to memory included (#96): the flag already lets
                        // edit_file and bash write those files unasked.
                        if let Some(flag) = auto.filter(|_| flagged.is_none()) {
                            let text = prompt_text(&prompt.action, style.color);
                            let shown = text.rsplit_once('\n').map_or(&*text, |(head, _)| head);
                            // This replaces the tool line, so use the same gutter on a terminal.
                            let owner = crew.map_or(String::new(), |name| format!("{name}: "));
                            let mut block = Vec::new();
                            writeln!(block, "{}{gutter}{owner}auto-approved ({flag}):{}", style.paint(DIM), style.paint(RESET))?;
                            for line in shown.split('\n').skip(1) {
                                writeln!(block, "{indent}{line}")?;
                            }
                            // A note steers every later session, so it always
                            // shows (#96); the rest only with the detail (#119).
                            if quiet && !prompt.action.starts_with("remember") {
                                hidden.borrow_mut().extend(block);
                            } else {
                                let (_, errors) = &mut *terminal.borrow_mut();
                                wipe(&spinner, &live_rows, errors)?;
                                release(&held, errors)?;
                                errors.write_all(&block)?;
                                errors.flush()?;
                            }
                            prompt.answer(Approval::Approved, flag, session)?;
                            continue;
                        }
                        let mut discarded = 0;
                        while input.try_recv().is_ok() {
                            discarded += 1;
                        }
                        {
                            let (_, errors) = &mut *terminal.borrow_mut();
                            wipe(&spinner, &live_rows, errors)?;
                            release(&held, errors)?;
                            write!(errors, "{}", view.borrow_mut().settle(style, width()))?;
                            if discarded > 0 {
                                writeln!(errors, "(discarded {discarded} line(s) typed before this prompt)")?;
                            }
                            if let Some(reason) = &flagged {
                                let flag = auto.unwrap_or("--purr");
                                writeln!(errors, "{flag} asks first: {}", display_text(reason))?;
                            }
                            let text = prompt_text(&prompt.action, style.color);
                            match text.rsplit_once('\n') {
                                // The heading replaces `confirm:`; the question line gets the
                                // bar under it, like the chat prompt.
                                Some((head, question)) if style.tty => {
                                    let action = head.split_once('\n').map_or(head, |(_, action)| action);
                                    let bar = status_bar(style, &items.borrow(), APPROVAL_HINT, width()) + "\n";
                                    let heading = approval_heading(style, &prompt.action);
                                    if let Some(name) = crew {
                                        writeln!(errors, "{gutter}{name}: {heading}")?;
                                        for line in action.split('\n') {
                                            writeln!(errors, "{indent}{line}")?;
                                        }
                                    } else {
                                        writeln!(errors, "{heading}\n{action}")?;
                                    }
                                    write!(errors, "{}", live_prompt("", question, &bar))?;
                                }
                                _ => write!(errors, "{text}")?,
                            }
                            errors.flush()?;
                        }
                        // A fresh editor: nothing typed before the prompt can answer it.
                        let ended = Cell::new(false);
                        let stopped = Cell::new(false);
                        let answer = async {
                            let mut answer = Editor::default();
                            loop {
                                let key = match input.recv().await {
                                    Some(Ok(Input::Line(line))) => return Some(line),
                                    // A y/n answer is one line, and typed: a paste can't answer.
                                    Some(Ok(Input::Key(Key::Newline) | Input::Paste(_))) => continue,
                                    Some(Ok(Input::Key(key))) => key,
                                    _ => return None,
                                };
                                let (_, errors) = &mut *terminal.borrow_mut();
                                match answer.key(key) {
                                    Edit::Submit(line) => {
                                        let _ = writeln!(errors);
                                        ended.set(true);
                                        return Some(line);
                                    }
                                    // Esc stops the turn here too (#123); it can
                                    // never approve.
                                    Edit::Esc => {
                                        let _ = writeln!(errors);
                                        ended.set(true);
                                        stopped.set(true);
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
                            _ = async {
                                tokio::select! {
                                    _ = &mut shutdown => {}
                                    _ = signalled(&mut interrupts) => {}
                                }
                            } => {
                                cancellation.cancel();
                                ending = Ending::Interrupted;
                                Approval::Cancelled
                            }
                            // The tool stopped waiting: this prompt can no longer approve anything.
                            _ = prompt.closed() => Approval::Cancelled,
                            line = answer => match stopped.get() {
                                false => Approval::from_answer(line.as_deref()),
                                true => {
                                    cancellation.cancel();
                                    ending = Ending::Cancelled;
                                    spinner.set((false, "cancelling"));
                                    Approval::Cancelled
                                }
                            },
                        };
                        let (_, errors) = &mut *terminal.borrow_mut();
                        if style.tty {
                            // Off the question line and onto the bar's row, then erase it.
                            if !ended.get() {
                                writeln!(errors)?;
                            }
                            write!(errors, "{CLEAR_LIVE}")?;
                        }
                        if approval != Approval::Approved {
                            writeln!(errors, "not approved")?;
                        }
                        prompt.answer(approval, "user", session)?;
                    }
                }
            }
        };
        // Steering the turn ended before taking waits like a queued message.
        let left: Vec<String> = steering.lock().expect("steering lock").drain(..).collect();
        for line in left.into_iter().rev() {
            queue.push_front(line);
        }
        if ending == Ending::Cancelled {
            // Esc stops the work, so nothing queued behind it starts by itself:
            // it goes back in the input line, before anything typed since (#123).
            queue.push_back(editor.text());
            queue.retain(|text| !text.trim().is_empty());
            editor.set(&queue.drain(..).collect::<Vec<_>>().join("\n"));
            turn.keep |= !editor.is_empty();
        }
        let tokens = turn.tokens;
        let outcome = chat::finish(agent, session, turn, ending)?;
        if spinner.get().0 {
            write!(errors, "{}{CLEAR_LIVE}", up(live_rows.get()))?;
        }
        release(&held, errors)?;
        write!(errors, "{}", view.borrow_mut().settle(style, width()))?;
        let response = match outcome {
            Outcome::Cancelled { kept } => {
                let note = match (kept, editor.is_empty()) {
                    // Nothing happened yet: the message comes back to edit.
                    (false, _) => {
                        editor.set(&line);
                        "your message is back in the input line"
                    }
                    (true, true) => {
                        "Mr. Pip remembers what you asked and what was done: say what to change (Up for your message)"
                    }
                    (true, false) => {
                        "Mr. Pip remembers what you asked; what you typed is in the input line"
                    }
                };
                writeln!(errors, "cancelled; {note}")?;
                errors.flush()?;
                continue;
            }
            Outcome::Interrupted => {
                writeln!(errors, "interrupted: {}", ApiError::Cancelled)?;
                errors.flush()?;
                writeln!(output)?;
                output.flush()?;
                return Ok(());
            }
            Outcome::Reply(response) => Ok(response),
            Outcome::Failed(error) => Err(error),
        };
        match response {
            Ok(response) => {
                let mut visible_text = false;
                for text in output_text(&response.output) {
                    write!(output, "{}", stream.borrow_mut().finish(style, text))?;
                    visible_text |= !text.is_empty();
                }
                output.flush()?;
                if !visible_text {
                    writeln!(errors, "warning: response contained no visible text")?;
                    errors.flush()?;
                }
                if response.status == "incomplete" {
                    writeln!(errors, "warning: response truncated (max_tokens reached)")?;
                    errors.flush()?;
                }
                if let Ask::Compact = ask {
                    writeln!(
                        errors,
                        "compacted: this summary replaces {before} history items"
                    )?;
                    errors.flush()?;
                }
            }
            Err(error) => {
                writeln!(errors, "error: {}", display_text(&error.to_string()))?;
                errors.flush()?;
            }
        }
        if style.tty {
            // A dim caption under the reply: this turn's tokens and time. The
            // session's total is on the status bar.
            let (input, output) = tokens;
            writeln!(
                errors,
                "{}  {input} in · {output} out · {:.1}s{}",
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
    #[test]
    fn clear_redraws_the_banner_with_the_new_session() {
        let info: Vec<String> = ["Mr. Pip v1", "model      m", "resumed    old (3 items)"]
            .map(String::from)
            .into();
        assert_eq!(
            super::fresh_banner(&info, Some("new"))[1..],
            ["model      m", "session    new"]
        );
        let off = ["session    not saved".to_string()];
        assert_eq!(super::fresh_banner(&off, None), off);
    }

    use super::*;

    /// #141: a repeated call asks under either flag; other actions as before.
    #[test]
    fn a_repeated_call_asks_whatever_the_flag() {
        let repeat = "repeat (3 times in a row):\nread_file {}";
        for flag in [Some("--purr"), Some("--dangerously-purr")] {
            assert!(asks_first(flag, repeat).is_some());
            assert!(asks_first(flag, "bash in /w:\nls").is_none());
            assert!(asks_first(flag, "web_fetch:\nGET https://x").is_none());
        }
        // #150: a credential file asks under --purr only.
        assert!(asks_first(Some("--purr"), "read_file ~/.ssh/id_rsa").is_some());
        assert!(asks_first(Some("--purr"), "read_file ~/.bashrc").is_none());
        assert!(asks_first(Some("--dangerously-purr"), "read_file ~/.ssh/id_rsa").is_none());
    }
    use crate::api::{ApiError, Request, Response};
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::future::pending;
    use std::rc::Rc;
    use tokio::sync::oneshot;

    enum Step {
        Reply(Result<Response, ApiError>),
        Pending {
            started: oneshot::Sender<()>,
            dropped: Rc<Cell<bool>>,
        },
        /// Says it started, then replies once released.
        Held {
            started: oneshot::Sender<()>,
            release: oneshot::Receiver<()>,
            reply: Box<Step>,
        },
    }

    #[derive(Clone)]
    struct FakeClient {
        steps: Rc<RefCell<VecDeque<Step>>>,
        requests: Rc<RefCell<Vec<Request>>>,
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

    impl ModelClient for FakeClient {
        async fn create(&self, request: &Request) -> Result<Response, ApiError> {
            self.requests.borrow_mut().push(request.clone());
            let step = self
                .steps
                .borrow_mut()
                .pop_front()
                .expect("unexpected API call");
            let step = match step {
                Step::Held {
                    started,
                    release,
                    reply,
                } => {
                    let _ = started.send(());
                    let _ = release.await;
                    *reply
                }
                step => step,
            };
            match step {
                Step::Held { .. } => unreachable!(),
                Step::Reply(reply) => reply,
                Step::Pending { started, dropped } => {
                    let _guard = DropFlag(dropped);
                    let _ = started.send(());
                    pending().await
                }
            }
        }
    }

    fn reply(output: serde_json::Value, status: &str) -> Step {
        Step::Reply(Ok(serde_json::from_value(serde_json::json!({
            "id": "resp_test", "model": "test", "status": status, "output": output,
            "usage": { "input_tokens": 1, "output_tokens": 1 }
        }))
        .unwrap()))
    }

    fn message(texts: &[&str]) -> serde_json::Value {
        let parts: Vec<_> = texts
            .iter()
            .map(|text| serde_json::json!({ "type": "output_text", "text": text }))
            .collect();
        serde_json::json!({ "type": "message", "role": "assistant", "content": parts })
    }

    fn reasoning() -> serde_json::Value {
        serde_json::json!({ "type": "reasoning", "id": "rs", "summary": [], "encrypted_content": "secret" })
    }

    fn text_reply(text: &str) -> Step {
        reply(serde_json::json!([message(&[text])]), "completed")
    }

    fn input(lines: &[&str]) -> Receiver<io::Result<Input>> {
        let (sender, receiver) = mpsc::channel(lines.len().max(1));
        for line in lines {
            sender.try_send(Ok(Input::from(*line))).unwrap();
        }
        receiver
    }

    #[test]
    fn tab_completes_a_command_and_leaves_other_text_alone() {
        let mut editor = Editor::default();
        for (typed, text, hint) in [
            ("/co", "/config ", "tab: /config /context /compact"),
            ("o", "/config o", IDLE_HINT),
            ("\x15/", "/help ", "tab: /help /new /clear /resume …"),
            ("\x15/zz", "/zz", IDLE_HINT),
        ] {
            for c in typed.chars() {
                let key = if c == '\x15' {
                    Key::Clear
                } else {
                    Key::Char(c)
                };
                edit(&mut editor, key);
            }
            assert_eq!(box_hint(&editor, IDLE_HINT), hint, "{typed:?}");
            assert!(matches!(edit(&mut editor, Key::Tab), Edit::Continue));
            assert_eq!(editor.text(), text);
        }
        // The only match shows as ghost text, so the bar drops it (#89); with
        // others it keeps listing them.
        editor.set("/mod");
        editor.ghost = ("el".into(), "", "");
        assert_eq!(box_hint(&editor, IDLE_HINT), IDLE_HINT);
        editor.set("/m");
        assert_eq!(box_hint(&editor, IDLE_HINT), "tab: /model /memory");
    }

    #[tokio::test]
    async fn enter_during_a_turn_queues_messages_in_order_and_esc_hands_back_the_rest() {
        let (started_one, one_started) = oneshot::channel();
        let (release_one, release) = oneshot::channel();
        let (started_two, two_started) = oneshot::channel();
        let client = FakeClient::new([
            Step::Held {
                started: started_one,
                release,
                reply: Box::new(text_reply("first")),
            },
            Step::Pending {
                started: started_two,
                dropped: Rc::new(Cell::new(false)),
            },
        ]);
        let mut agent = Agent::new(client.clone(), "test", 100);
        let (keys, mut input) = mpsc::channel(64);
        let typed = |keys: &mpsc::Sender<io::Result<Input>>, text: &str| {
            for c in text.chars() {
                let key = if c == '\n' { Key::Enter } else { Key::Char(c) };
                keys.try_send(Ok(Input::Key(key))).unwrap();
            }
        };
        let (mut output, mut errors) = (Vec::new(), Vec::new());
        let mut options = ChatOptions {
            style: Style {
                tty: true,
                ..Style::default()
            },
            ..ChatOptions::default()
        };
        let (_, mut prompts) = mpsc::channel(1);
        let chat = run_chat_with_prompts(
            &mut agent,
            &mut input,
            &mut prompts,
            &mut output,
            &mut errors,
            pending(),
            &mut options,
        );
        let user = async {
            typed(&keys, "one\n");
            one_started.await.unwrap();
            // Two messages while the first turn runs; a blank Enter queues nothing.
            typed(&keys, "two\n\nthree\n");
            while keys.capacity() < keys.max_capacity() {
                tokio::task::yield_now().await;
            }
            release_one.send(()).unwrap();
            // "two" started by itself; Esc cancels it, then input ends.
            two_started.await.unwrap();
            keys.try_send(Ok(Input::Key(Key::Esc))).unwrap();
            drop(keys);
        };
        let (result, ()) = tokio::join!(chat, user);
        result.unwrap();
        let requests = client.requests.borrow();
        // "three" never reached the model: a third request would have panicked.
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[1].input.last(),
            Some(&crate::api::user_message("two"))
        );
        let (output, errors) = (
            String::from_utf8(output).unwrap(),
            String::from_utf8(errors).unwrap(),
        );
        assert!(output.contains("> two\n"), "{output:?}");
        // While the first turn ran, the box under the spinner showed the typing.
        assert!(errors.contains("thinking… "), "{errors:?}");
        assert!(errors.contains("\n> two\n"), "{errors:?}");
        for expected in [
            // Pinned right above the box's rule, in the order they go (#129).
            "\n  queued: two\n  queued: three\n─",
            "what you typed is in the input line",
        ] {
            assert!(errors.contains(expected), "{expected}: {errors:?}");
        }
        // Sent, it is an ordinary message and no longer waits.
        let (_, second) = errors.rsplit_once("queued: three").unwrap();
        assert!(!second.contains("queued: two"), "{errors:?}");
        // "three" is in the box to send, so "two" stays in history (#123).
        let (_, after) = output.rsplit_once("\n> ").unwrap();
        assert!(after.starts_with("three\n"), "{output:?}");
        assert_eq!(
            agent.history()[2..],
            [
                crate::api::user_message("two"),
                crate::api::user_message(chat::STOPPED_NOTE)
            ]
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
                retry_after: None,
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
        assert!(crate::api::output_text(&agent.history()[1..]).eq([text]));
    }

    #[tokio::test]
    async fn slash_commands_run_locally_and_only_messages_reach_the_model() {
        let client = FakeClient::new([text_reply("one"), text_reply("two")]);
        let mut agent = Agent::new(client.clone(), "m1", 100);
        let (mut output, mut errors) = (Vec::new(), Vec::new());
        run_chat(
            &mut agent,
            &mut input(&[
                "/nope",
                "/model a b c",
                "//etc is a path",
                "/model",
                "/model m2",
                "/new",
                "after",
                "/help",
                "/exit",
                "never sent",
            ]),
            &mut output,
            &mut errors,
            pending(),
        )
        .await
        .unwrap();
        let errors = String::from_utf8(errors).unwrap();
        for expected in [
            "error: unknown command /nope",
            "error: wrong arguments for /model",
            "model m1\n",
            "model is now m2",
            "history cleared",
            "/resume [id|last]",
        ] {
            assert!(errors.contains(expected), "{expected}: {errors}");
        }
        let requests = client.requests.borrow();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].model, "m1");
        assert_eq!(
            requests[0].input[0],
            crate::api::user_message("/etc is a path")
        );
        // `/new` dropped the first turn; `/model` applies from the next request.
        assert_eq!(requests[1].model, "m2");
        assert_eq!(requests[1].input, [crate::api::user_message("after")]);
        assert!(String::from_utf8(output).unwrap().ends_with("You: \n"));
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
            serde_json::json!([reasoning(), message(&["first", "second"])]),
            "completed",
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
        assert_eq!(agent.history().len(), 5);
        assert_eq!(agent.history()[1], reasoning());
        let requests = client.requests.borrow();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].input.len(), 4);
        assert_eq!(requests[0].input[0], crate::api::user_message("  hello  "));
    }

    /// A text reply that reports `input` tokens, for the context gauge.
    fn sized_reply(text: &str, input: u64) -> Step {
        Step::Reply(Ok(serde_json::from_value(serde_json::json!({
            "id": "resp_test", "model": "test", "status": "completed", "output": [message(&[text])],
            "usage": { "input_tokens": input, "output_tokens": 1 }
        }))
        .unwrap()))
    }

    fn too_long() -> Step {
        Step::Reply(Err(ApiError::Http {
            status: reqwest::StatusCode::BAD_REQUEST,
            request_id: None,
            error_type: Some("invalid_request_error (context_length_exceeded)".into()),
            message: "Your input exceeds the context window of this model.".into(),
            retry_after: None,
        }))
    }

    async fn chat_with_window(
        agent: &mut Agent<FakeClient>,
        lines: &[&str],
        window: Option<u64>,
    ) -> (String, String) {
        let (mut output, mut errors) = (Vec::new(), Vec::new());
        let (_, mut prompts) = mpsc::channel(1);
        let mut options = ChatOptions {
            settings: serde_json::json!({ "context_window": window }),
            ..ChatOptions::default()
        };
        let (input, prompts) = (&mut input(lines), &mut prompts);
        run_chat_with_prompts(
            agent,
            input,
            prompts,
            &mut output,
            &mut errors,
            pending(),
            &mut options,
        )
        .await
        .unwrap();
        (
            String::from_utf8(output).unwrap(),
            String::from_utf8(errors).unwrap(),
        )
    }

    /// #112: past 80% of `context_window`, the next message compacts first,
    /// keeping the last two turns verbatim; the summary isn't shown.
    #[tokio::test]
    async fn a_message_past_the_threshold_compacts_first_and_keeps_recent_turns() {
        let client = FakeClient::new([
            sized_reply("a1", 10),
            sized_reply("a2", 10),
            sized_reply("a3", 90),
            text_reply("SUMMARY"),
            text_reply("a4"),
        ]);
        let mut agent = Agent::new(client.clone(), "test", 100);
        agent.set_goals(
            crate::goals::parse(r#"{"goals":[{"goal":"Ship it","status":"active"}]}"#).unwrap(),
        );
        let lines = ["one", "two", "three", "four"];
        let (output, errors) = chat_with_window(&mut agent, &lines, Some(100)).await;
        assert!(errors.contains("compacted (context 90% full)"), "{errors}");
        assert!(
            output.contains("a4") && !output.contains("SUMMARY"),
            "{output}"
        );
        let requests = client.requests.borrow();
        assert_eq!(requests.len(), 5);
        // Only the first turn is summarized.
        assert_eq!(requests[3].input.len(), 3);
        assert_eq!(requests[3].input[0], crate::api::user_message("one"));
        // Note, summary, turns two and three verbatim, then the message.
        let last = &requests[4].input;
        assert_eq!(last.len(), 7);
        // The goals word for word, and still kept (#123).
        assert_eq!(
            last[0],
            crate::api::user_message(format!(
                "{}\n\nThe goals list at that point:\n[active] Ship it",
                chat::COMPACT_NOTE
            ))
        );
        assert_eq!(agent.goals().len(), 1);
        assert_eq!(last[2], crate::api::user_message("two"));
        assert_eq!(last[6], crate::api::user_message("four"));
    }

    /// #112: a request refused as too long compacts once and is retried, with
    /// or without `context_window`; refused again, the error shows as before.
    #[tokio::test]
    async fn an_overflow_compacts_once_and_retries_the_turn() {
        let client = FakeClient::new([
            text_reply("a1"),
            too_long(),
            text_reply("SUMMARY"),
            text_reply("a2"),
        ]);
        let mut agent = Agent::new(client.clone(), "test", 100);
        let (output, errors) = chat_with_window(&mut agent, &["one", "two"], None).await;
        assert!(
            errors.contains("compacted (the provider refused"),
            "{errors}"
        );
        assert!(!errors.contains("error:"), "{errors}");
        assert!(
            output.contains("a2") && !output.contains("SUMMARY"),
            "{output}"
        );
        {
            let requests = client.requests.borrow();
            assert_eq!(requests.len(), 4);
            // The refused message isn't summarized; it is sent again after the summary.
            assert_eq!(requests[2].input.len(), 3);
            assert_eq!(requests[3].input.len(), 3);
            assert_eq!(requests[3].input[2], crate::api::user_message("two"));
        }

        let client = FakeClient::new([text_reply("a1"), too_long(), text_reply("S"), too_long()]);
        let mut agent = Agent::new(client.clone(), "test", 100);
        let (_, errors) = chat_with_window(&mut agent, &["one", "two"], Some(1000)).await;
        assert_eq!(errors.matches("compacted").count(), 1, "{errors}");
        assert!(errors.contains("error: model API HTTP 400"), "{errors}");
        assert_eq!(client.requests.borrow().len(), 4);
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
        assert_eq!(client.requests.borrow()[1].input.len(), 1);
        assert_eq!(agent.history().len(), 2);
    }

    #[tokio::test]
    async fn nontext_and_truncated_responses_warn_without_exposing_thinking() {
        let client = FakeClient::new([reply(serde_json::json!([reasoning()]), "incomplete")]);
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
