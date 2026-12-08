use mr_pip::{
    agent::{Agent, Custom, ModelClient, Role, WRITERS, Wire, register_delegate},
    api::AnthropicClient,
    bash::register_bash,
    chat::{self, Approvals, Prompt, Stats},
    code_search::register_code_search,
    config::{
        self, Api, Config, ConfigFile, context_window, max_tokens, role_model, sessions_enabled,
        web_search,
    },
    edit_file::register_edit_file,
    goals::register_goals,
    line_editor::{RawMode, spawn_input, spawn_keys},
    list_files::register_list_files,
    read_file::register_read_file,
    remember::register_remember,
    render::{CLEAR_SCREEN, Padded, Style, banner, short_path},
    responses::ResponsesClient,
    session::{self, Session},
    skills::register_skill,
    terminal::{ChatOptions, roster, run_chat_with_prompts},
    tools::{Cancellation, ToolContext, ToolRegistry},
    web_fetch::register_web_fetch,
    web_search::register_web_search,
};
use serde_json::json;
use std::{
    ffi::OsString,
    io::{self, Write},
    process::ExitCode,
    sync::Arc,
};
use tokio::sync::mpsc::Receiver;

const SYNOPSIS: &str =
    "mrpip [--no-tools] [--purr | --dangerously-purr] [--resume ID] [--crew NAME] [--verbose]";

const HELP: &str = "

Settings are read from MRPIP_* env vars, then .mrpip/config at the repo's git root, then ~/.mrpip/config
(both TOML; the home one mode 0600). A repo file can't set api, base_url, api_key or api_key_env.
  api         MRPIP_API       responses (OpenAI Responses API, default) or anthropic (Messages API)
  base_url    MRPIP_BASE_URL  API root, e.g. https://api.openai.com/v1
  api_key     MRPIP_API_KEY   credential sent only to base_url
  api_key_env MRPIP_API_KEY_ENV  instead of api_key: the env var holding the key, e.g. ANTHROPIC_API_KEY
  default_model  MRPIP_MODEL  starting model ID; /model doesn't save changes
  [models] socks, mittens, garfield, cheshire, stan, chester  (MRPIP_MODEL_SOCKS, ...)
              the model for one crew member; unset uses the session's model
  [apis] pip, socks, mittens, garfield, cheshire, stan, chester  (MRPIP_API_PIP, ...)
              one member's protocol, so a crew can mix them; unset uses api
  max_tokens  MRPIP_MAX_TOKENS  output budget (default 4096)
  sessions    MRPIP_SESSIONS  true (default; on in the env) saves every session to ~/.mrpip/sessions/<id>.jsonl
  context_window  MRPIP_CONTEXT_WINDOW  the model's context window in tokens, so /usage can show how full it is and
              a message at 80% compacts history first (optional; a too-long request compacts either way)
  [prices] <model> = [input, output, cached input?, cache write?]  (file only) USD per million tokens,
              e.g. \"gpt-5\" = [1.25, 10, 0.125]; estimates the session cost when the provider doesn't report it
  web_search  MRPIP_WEB_SEARCH  local adds a web_search tool that works on any provider (no key; queries go to Exa, exa.ai);
              hosted uses the provider's own web_search tool (only some providers run one); off (default)
Edits to either file apply from the next turn for default_model, [models], [members] and [prices]; the others ([apis] too) need a restart.
  /config shows which file or env var each setting came from.
Your own crew members: a [members.<name>] table with description, prompt, and optional model and
  tools (\"read-only\" or \"none\", the default) adds one beside the built-in four, in either file.
Saved crews: a [crews.<name>] table overrides the top of the file, e.g. stronger models
  or another provider and key. /crews lists each one's models; /crew <name> picks one mid-session (Mr. Pip on the same api only),
  and /crew default goes back to the top of the file.
Settings are what you want on every run. Flags are choices for this run only, and anything that skips a question
  (--purr, --dangerously-purr) is only ever a flag: it is never read from the environment, the config file or a saved session.
Tools are on by default (responses API; Linux kernel 5.6+). Mr. Pip coordinates with read_file, list_files, code_search,
  web_fetch, remember, goals and delegate. Commands and edits are Mittens' job, on his crew: only Mittens has bash and edit_file.
  Tools work over either api. The workspace is the directory mrpip is started in.
  bash's working directory is the workspace, but that is NOT a sandbox: approved commands can reach any path or the network.
--no-tools: text-only chat.
By default every bash command, file edit, web fetch and note to memory is shown and happens only if you answer y.
--purr: approve file edits, web fetches, notes and bash commands without asking, for this run only, unless a guard flags the
  bash command: recursive rm, disk formatting and raw-device writes, git reset --hard, git clean -f, force pushes,
  recursive chmod/chown of system or home directories, shutdown/reboot, fork bombs, and anything it cannot analyse.
  Flagged commands ask as usual, with the reason. The rest are summed up on screen (ctrl+o shows each one).
  The guard is a short denylist, NOT a sandbox and NOT a promise of safety: it cannot see what a script, build tool or
  interpreter does, edits and network access are not checked, and anything the model reads can steer it.
--dangerously-purr: approve EVERY bash command, file edit, web fetch and note without asking, for this run only, except a few
  catastrophic commands, which still ask: recursive rm of / or the home directory, mkfs, writing onto a device, and a
  force push to main or master. NOTHING ELSE IS CHECKED. bash is not sandboxed: the model can run any command, reach
  outside the workspace, change or delete anything you can, and reach the network, with nobody checking. Use only where
  a mistake is cheap to undo.
--resume ID: continue a saved session (ID is its file name without .jsonl, or `last`), on the config it last used.
--crew NAME: start with a saved crew (a `[NAME]` section of ~/.mrpip/config).
  Session logs hold everything the model saw, including file contents and command output; never the API key.
--verbose: also log API request/response metadata and raw tool inputs and outputs to stderr
  (bash commands, file contents and search results are printed unredacted; the API key never is).
  Without it, each tool line shows the call's inputs with likely credentials replaced by [redacted]: best effort,
  not a security boundary.
--help, -h: print this help and exit.
--version, -V: print the version and exit.
A flag's value may also be written --flag=value.
In chat, /help lists slash commands (/new, /resume, /sessions, /model, /config, /crew, /crews, /usage, /tools, /memory, /skill, /compact, /exit).";

#[derive(Debug, Default, PartialEq)]
struct Options {
    no_tools: bool,
    verbose: bool,
    /// `--purr` ("guarded", #69) or `--dangerously-purr` ("all", #68); `None` asks.
    approve: Option<&'static str>,
    resume: Option<String>,
    /// `--crew NAME` (#133): a `[NAME]` section of the config file.
    crew: Option<String>,
}

#[derive(Debug, PartialEq)]
enum Cli {
    Help,
    Version,
    Run(Options),
}

/// Flags removed in #72 and what to use instead.
fn removed(flag: &str) -> Option<&'static str> {
    Some(match flag {
        "--tools" => "--tools was removed: tools are on by default",
        "--workspace" => "--workspace was removed: start mrpip in that directory instead",
        "--auto-web-fetch" => "--auto-web-fetch was removed: web fetches ask first unless --purr",
        _ => return None,
    })
}

fn parse(args: Vec<OsString>) -> Result<Cli, String> {
    // Anywhere on the line, and before any other argument is judged.
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        return Ok(Cli::Help);
    }
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        return Ok(Cli::Version);
    }
    let usage = || format!("usage: {SYNOPSIS} (see --help)");
    let mut options = Options::default();
    let mut seen = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        // Not echoed: an argument can be a private path.
        let arg = arg.into_string().map_err(|_| usage())?;
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_owned())),
            _ => (arg.as_str(), None),
        };
        if let Some(message) = removed(flag) {
            return Err(message.into());
        }
        if ![
            "--no-tools",
            "--verbose",
            "--purr",
            "--dangerously-purr",
            "--resume",
            "--crew",
        ]
        .contains(&flag)
        {
            return Err(usage());
        }
        if seen.iter().any(|seen| seen == flag) {
            return Err(format!("{flag} given more than once"));
        }
        seen.push(flag.to_owned());
        let takes_value = flag == "--resume" || flag == "--crew";
        if !takes_value && inline.is_some() {
            return Err(format!("{flag} takes no value"));
        }
        let mut value = || {
            inline
                .clone()
                .or_else(|| args.next().and_then(|value| value.into_string().ok()))
                .filter(|value| !value.is_empty() && !value.starts_with("--"))
        };
        match flag {
            "--no-tools" => options.no_tools = true,
            "--verbose" => options.verbose = true,
            "--purr" | "--dangerously-purr" => {
                if options.approve.is_some() {
                    return Err("give --purr or --dangerously-purr, not both".into());
                }
                options.approve = Some(if flag == "--purr" { "guarded" } else { "all" });
            }
            "--crew" => {
                options.crew = Some(value().ok_or("--crew requires a crew name")?);
            }
            _ => {
                options.resume = Some(value().ok_or("--resume requires a session id or `last`")?);
            }
        }
    }
    if options.no_tools && options.approve.is_some() {
        return Err("--purr and --dangerously-purr need tools; drop --no-tools".into());
    }
    Ok(Cli::Run(options))
}

/// Tools that only read; the whole toolset of socks and garfield.
const READ_ONLY: [&str; 4] = ["read_file", "list_files", "code_search", "web_fetch"];

/// What Mr. Pip has besides those. He coordinates: `WRITERS` go to mittens
/// only, so changes and commands are always delegated (#116).
const COORDINATE: [&str; 3] = ["remember", "goals", "delegate"];

fn registry<'a>(
    workspace: &std::path::Path,
    names: impl Iterator<Item = &'a str>,
) -> Result<ToolRegistry, &'static str> {
    let mut registry = ToolRegistry::default();
    for name in names {
        match name {
            "read_file" => register_read_file(&mut registry, workspace)?,
            "list_files" => register_list_files(&mut registry, workspace)?,
            "code_search" => register_code_search(&mut registry, workspace)?,
            "bash" => register_bash(&mut registry, workspace)?,
            "edit_file" => register_edit_file(&mut registry, workspace)?,
            "web_fetch" => register_web_fetch(&mut registry)?,
            "web_search" => register_web_search(&mut registry)?,
            "remember" => {
                register_remember(&mut registry, std::env::var_os("HOME").map(Into::into))?
            }
            "goals" => register_goals(&mut registry)?,
            "delegate" => register_delegate(&mut registry)?,
            "skill" => register_skill(
                &mut registry,
                workspace,
                std::env::var_os("HOME").map(Into::into),
            )?,
            _ => return Err("unknown tool name"),
        }
    }
    Ok(registry)
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let options = match parse(std::env::args_os().skip(1).collect())? {
        Cli::Help => {
            println!("Usage: {SYNOPSIS}{HELP}");
            return Ok(());
        }
        Cli::Version => {
            println!("mrpip {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Cli::Run(options) => options,
    };
    let mut file = ConfigFile::load()?;
    // Sessions are on or off for the whole run, whatever a switch says.
    let save = sessions_enabled(&file.named(options.crew.as_deref())?)?;
    if options.resume.is_some() && !save {
        return Err("--resume needs sessions on".into());
    }
    let mut resumed = options.resume.as_deref().map(Session::resume).transpose()?;
    // The crew a resumed session last used, unless --crew names one (#133).
    let mut name = options
        .crew
        .clone()
        .or_else(|| resumed.as_ref()?.start["crew"].as_str().map(str::to_owned))
        .filter(|name| name != config::DEFAULT_CREW);
    let style = Style::detect(options.verbose);
    let (mut carry, mut terminal) = (None, None);
    loop {
        let named = file.named(name.as_deref())?;
        let next = start(
            &options,
            named,
            name.clone(),
            save,
            style,
            resumed.take(),
            carry.take(),
            &mut terminal,
        )
        .await?;
        match next {
            Some((next, state)) => {
                (name, carry) = (next, Some(state));
                file = ConfigFile::load()?;
            }
            None => return Ok(()),
        }
    }
}

/// What a switch to another crew (#133) keeps.
struct Carry {
    history: Vec<mr_pip::api::Item>,
    goals: Vec<mr_pip::goals::Goal>,
    stats: Stats,
    session: Option<Session>,
}

/// The raw terminal and the input thread, kept across switches: a second
/// reader would take keystrokes from the first.
struct Terminal {
    _raw: Option<RawMode>,
    input: Receiver<io::Result<mr_pip::line_editor::Input>>,
}

/// Builds the chat on crew `name` and runs it. `Some` is a switch to
/// another crew, with what carries over.
#[allow(clippy::too_many_arguments)] // startup's pieces, each from run
async fn start(
    options: &Options,
    file: ConfigFile,
    name: Option<String>,
    save: bool,
    style: Style,
    resumed: Option<session::Resumed>,
    carry: Option<Carry>,
    terminal: &mut Option<Terminal>,
) -> Result<Option<(Option<String>, Carry)>, Box<dyn std::error::Error>> {
    let max_tokens = max_tokens(&file)?;
    let context_window = context_window(&file)?;
    let web_search = web_search(&file)?;
    // Validate and pin authority before discovery or any inference request.
    let (confirmation, mut prompts) = Approvals::new();
    // Tools are on by default, in the startup directory, over either API (#149).
    let tools = if !options.no_tools {
        let workspace = std::env::current_dir().map_err(|_| "cannot resolve startup workspace")?;
        // Without tools there is nothing to approve.
        let approve = options.approve.unwrap_or("ask");
        let search = (web_search == "local").then_some("web_search");
        // Only with a skill to load (#83); its list is in the system prompt.
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        let skill =
            (!mr_pip::skills::names(&workspace, home.as_deref()).is_empty()).then_some("skill");
        let registry = registry(
            &workspace,
            READ_ONLY
                .iter()
                .chain(&COORDINATE)
                .copied()
                .chain(search)
                .chain(skill),
        )?;
        Some((
            registry,
            ToolContext {
                workspace,
                confirmation: Some(Arc::new(confirmation)),
                cancellation: Cancellation::default(),
            },
            approve,
        ))
    } else {
        None
    };
    let config = Config::load(&file)?;
    // Mr. Pip's own protocol, which his history is native to (#149).
    let pip_api = config::role_api(&file, "pip")?;
    let api_name = match pip_api.unwrap_or(config.api) {
        Api::Anthropic => "anthropic",
        Api::Responses => "responses",
    };
    // Settings only: the key and auth headers are never written.
    let settings = json!({
        "version": env!("CARGO_PKG_VERSION"),
        // The saved crew (#133); null is the top of the file.
        "crew": name,
        "api": api_name,
        "base_url": config.base_url,
        "model": config.default_model,
        "max_tokens": max_tokens,
        "context_window": context_window,
        "tools": tools.is_some(),
        // Search is a tool either way, so it follows --no-tools (#54, #59).
        "web_search": if tools.is_some() { web_search } else { "off" },
        "workspace": tools.as_ref().map(|(_, context, _)| &context.workspace),
        // Which file or env var each setting came from (#137).
        "sources": chat::sources_json(&file),
        // "ask", "guarded" (--purr) or "all" (--dangerously-purr). This run's flag only: never read back on resume.
        "approve": tools.as_ref().map_or("ask", |(.., approve)| approve),
    });
    let switched = carry.is_some();
    let (history, goals, stats, session) = match (carry, resumed) {
        (Some(carry), _) => {
            let mut stats = carry.stats;
            stats.set_prices(file.prices().clone());
            if let Some(session) = &carry.session {
                session.record("switch", settings.clone())?;
            }
            (carry.history, carry.goals, stats, carry.session)
        }
        (None, Some(resumed)) => {
            let resumed = chat::continue_session(resumed, &settings)?;
            let stats = Stats::resumed(file.prices().clone(), &resumed.usage);
            (resumed.history, resumed.goals, stats, Some(resumed.session))
        }
        (None, None) => {
            let session = save
                .then(|| Session::create(settings.clone()))
                .transpose()?;
            (
                Vec::new(),
                Vec::new(),
                Stats::new(file.prices().clone()),
                session,
            )
        }
    };
    // The start screen, also redrawn by `/clear` (#95). Only on a terminal.
    let mut info = Vec::new();
    if style.tty {
        let workspace = tools
            .as_ref()
            .map(|(_, context, _)| short_path(&context.workspace));
        info = vec![
            format!("Mr. Pip v{}", env!("CARGO_PKG_VERSION")),
            format!("model      {} ({api_name})", config.default_model),
            match workspace {
                Some(workspace) => format!("workspace  {workspace}"),
                None => "tools      off".into(),
            },
            match (&session, &options.resume) {
                (Some(session), Some(_)) => {
                    format!("resumed    {} ({} items)", session.id, history.len())
                }
                (Some(session), None) => format!("session    {}", session.id),
                (None, _) => "session    not saved".into(),
            },
        ];
        if let Some(name) = &name {
            info.insert(2, format!("crew       {name}"));
        }
        match settings["approve"].as_str() {
            Some("all") => info.push(
                "approvals  OFF: almost any bash command runs unasked (--dangerously-purr)".into(),
            ),
            Some("guarded") => {
                info.push("approvals  auto; bash behind a denylist, NOT a sandbox (--purr)".into())
            }
            _ => {}
        }
        let mut screen = Padded::new(io::stderr(), true, style.color);
        if switched {
            let name = name.as_deref().unwrap_or(config::DEFAULT_CREW);
            writeln!(screen, "crew {name}: {} ({api_name})", config.default_model)?;
        } else {
            writeln!(screen, "{CLEAR_SCREEN}{}", banner(style.color, &info))?;
        }
    }
    let mut chat = Chat {
        members: None,
        prompts: &mut prompts,
        style,
        session,
        settings,
        stats,
        file,
        name,
        banner: info,
        terminal,
    };
    {
        {
            // Both protocols to the one base_url; each request picks (#149).
            let client = Wire {
                responses: ResponsesClient::new(&config.api_key, &config.base_url)?
                    .with_web_search(chat.settings["web_search"] == "hosted"),
                anthropic: AnthropicClient::new(&config.api_key, &config.base_url)?
                    .with_web_search(chat.settings["web_search"] == "hosted"),
                default: config.api,
            };
            let workspace = tools
                .as_ref()
                .map(|(_, context, _)| context.workspace.clone());
            let approve = tools.as_ref().map(|(.., approve)| *approve);
            let mut agent = match tools {
                Some((registry, context, _)) => {
                    Agent::with_tools(client, config.default_model, max_tokens, registry, context)?
                }
                None => Agent::new(client, config.default_model, max_tokens),
            };
            agent.set_api(pip_api);
            let mut prompt = chat::system_prompt(workspace.as_deref(), &session::today());
            if let Some(workspace) = &workspace {
                let mut environment = chat::approvals(approve.unwrap_or("ask")).to_owned();
                environment += &chat::cli_tools(std::env::var_os("PATH").as_deref());
                environment += &chat::git_snapshot(workspace).await;
                let home = std::env::var_os("HOME").filter(|home| !home.is_empty());
                let instructions = chat::project_instructions(
                    workspace,
                    home.as_deref().map(std::path::Path::new),
                );
                let skills = mr_pip::skills::prompt_section(
                    workspace,
                    home.as_deref().map(std::path::Path::new),
                );
                prompt = prompt + &environment + &instructions + &skills;
                // The crew (#76). What each may do is the tools it is given.
                let search = (chat.settings["web_search"] == "local").then_some("web_search");
                let read_only = || READ_ONLY.iter().copied().chain(search);
                let mut crew = Vec::new();
                for name in [
                    "socks", "mittens", "garfield", "cheshire", "stan", "chester",
                ] {
                    let registry = match name {
                        "socks" | "garfield" | "stan" => Some(registry(workspace, read_only())?),
                        "mittens" => Some(registry(workspace, read_only().chain(WRITERS))?),
                        // Edits for the config, never bash (#140).
                        "chester" => Some(registry(workspace, read_only().chain(["edit_file"]))?),
                        _ => None,
                    };
                    // The critic starts clean: no project instructions.
                    let rules = if name == "garfield" {
                        ""
                    } else {
                        &instructions
                    };
                    crew.push(Role {
                        name,
                        instructions: chat::crew_prompt(name, workspace, &session::today())
                            + &environment
                            + rules,
                        model: role_model(&chat.file, name),
                        api: config::role_api(&chat.file, name)?,
                        registry,
                        custom: None,
                    });
                }
                // Then the user's own (#125): read-only tools or none, never writers.
                let build: chat::Members = {
                    let (workspace, rules) =
                        (workspace.clone(), environment.clone() + &instructions);
                    Box::new(move |members| {
                        let read_only = || READ_ONLY.iter().copied().chain(search);
                        members
                            .iter()
                            .map(|member| Role {
                                // ponytail: leaked, a few bytes per member per config edit;
                                // make Role::name a String if edits ever get frequent.
                                name: Box::leak(member.name.clone().into_boxed_str()),
                                instructions: chat::member_prompt(
                                    member,
                                    &workspace,
                                    &session::today(),
                                ) + &rules,
                                model: member.model.clone(),
                                api: member.api,
                                registry: member
                                    .read_only
                                    .then(|| registry(&workspace, read_only()).ok())
                                    .flatten(),
                                custom: Some(Custom {
                                    description: member.description.clone(),
                                    source: member.source,
                                }),
                            })
                            .collect()
                    })
                };
                crew.extend(build(chat.file.members()));
                chat.members = Some(build);
                agent.set_crew(crew);
            }
            agent.set_instructions(prompt);
            agent.set_history(history);
            agent.set_goals(goals);
            run_chat(agent, chat).await
        }
    }
}

/// The chat's pieces, each built in `start`.
struct Chat<'a> {
    prompts: &'a mut Receiver<Prompt>,
    style: Style,
    session: Option<Session>,
    settings: serde_json::Value,
    stats: Stats,
    file: ConfigFile,
    name: Option<String>,
    banner: Vec<String>,
    terminal: &'a mut Option<Terminal>,
    /// Builds the user's own crew members (#125), again on a config edit.
    members: Option<chat::Members>,
}

async fn run_chat<C: ModelClient>(
    mut agent: Agent<C>,
    chat: Chat<'_>,
) -> Result<Option<(Option<String>, Carry)>, Box<dyn std::error::Error>> {
    let style = chat.style;
    // Register the signal handler before starting input or sending a request.
    // A detached input thread can block on stdin without blocking runtime exit.
    let interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    // On a terminal the chat loop takes each Ctrl-C itself (#79); a pipe has no
    // input line to clear, so the first one ends the chat.
    let (mut ends, interrupts) = if style.tty {
        (None, Some(interrupt))
    } else {
        (Some(interrupt), None)
    };
    let shutdown = async move {
        match &mut ends {
            Some(interrupt) => {
                interrupt.recv().await;
            }
            None => std::future::pending().await,
        }
    };
    // On a terminal, keystrokes are read raw and edited by the chat loop; the
    // guard restores the terminal on every return path, including errors.
    if chat.terminal.is_none() {
        *chat.terminal = Some(if style.tty {
            Terminal {
                _raw: Some(RawMode::enable()?),
                input: spawn_keys()?,
            }
        } else {
            Terminal {
                _raw: None,
                input: spawn_input(io::BufReader::new(io::stdin()))?,
            }
        });
    }
    let terminal = chat.terminal.as_mut().expect("set above");
    if style.tty {
        let mut screen = Padded::new(io::stderr(), true, style.color);
        write!(screen, "{}", roster(&agent, style))?;
    }
    // Before the first turn, not on the first request that uses a bad ID (#111).
    let models = chat::check_models(&agent, &chat.file, &chat::model_keys()).await;
    let mut errors = Padded::new(io::stderr(), style.tty, style.color);
    for warning in chat
        .file
        .warnings()
        .iter()
        .map(|w| format!("config: {w}"))
        .chain(models)
    {
        writeln!(errors, "{warning}")?;
    }
    let mut options = ChatOptions {
        style,
        session: chat.session,
        settings: chat.settings,
        stats: chat.stats,
        interrupts,
        detail: style.verbose,
        reload: Some(chat::Reload::new(chat.file, chat.name, chat.members)),
        banner: chat.banner,
        switch: None,
    };
    run_chat_with_prompts(
        &mut agent,
        &mut terminal.input,
        chat.prompts,
        // The margin around the chat on a terminal.
        &mut Padded::new(io::stdout(), style.tty, style.color),
        &mut Padded::new(io::stderr(), style.tty, style.color),
        shutdown,
        &mut options,
    )
    .await?;
    if let Some(name) = options.switch {
        let carry = Carry {
            history: agent.history().to_vec(),
            goals: agent.goals().to_vec(),
            stats: options.stats,
            session: options.session,
        };
        return Ok(Some((name, carry)));
    }
    // The margin left the cursor two columns in; the shell starts at column 0.
    if style.tty {
        eprint!("\r");
    }
    // Commands may have switched sessions (#44); name the current one.
    if let Some(session) = options.session {
        eprintln!("session saved: mrpip --resume {}", session.id);
    }
    // The raw terminal is restored before the process exits.
    chat.terminal.take();
    Ok(None)
}
