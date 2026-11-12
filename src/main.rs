use mr_pip::{
    agent::{Agent, ModelClient},
    api::AnthropicClient,
    bash::register_bash,
    chat::{self, Approvals, Prompt, Stats},
    code_search::register_code_search,
    config::{
        self, Api, Config, ConfigFile, context_window, max_tokens, sessions_enabled,
        web_search_enabled,
    },
    edit_file::register_edit_file,
    line_editor::{RawMode, spawn_input, spawn_keys},
    list_files::register_list_files,
    read_file::register_read_file,
    render::{Style, banner, short_path},
    responses::ResponsesClient,
    session::{self, Session},
    terminal::{ChatOptions, run_chat_with_prompts},
    tools::{Cancellation, ToolContext, ToolRegistry},
    web_fetch::register_web_fetch,
};
use serde_json::json;
use std::{ffi::OsString, io, process::ExitCode, sync::Arc};
use tokio::sync::mpsc::Receiver;

const SYNOPSIS: &str = "mrpip [--no-tools] [--approve LEVEL] [--resume ID] [--verbose]";

const HELP: &str = "

Settings are read from MRPIP_* env vars, then ~/.mrpip/config (`key = value` lines, mode 0600):
  api         MRPIP_API       responses (OpenAI Responses API, default) or anthropic (Messages API)
  base_url    MRPIP_BASE_URL  API root, e.g. https://api.openai.com/v1
  api_key     MRPIP_API_KEY   credential sent only to base_url
  model       MRPIP_MODEL     model ID
  max_tokens  MRPIP_MAX_TOKENS  output budget (default 4096)
  sessions    MRPIP_SESSIONS  on (default) saves every session to ~/.mrpip/sessions/<id>.jsonl; off
  context_window  MRPIP_CONTEXT_WINDOW  the model's context window in tokens, so /usage can show how full it is (optional)
  web_search  MRPIP_WEB_SEARCH  on lets the model use the provider's hosted web_search tool (needs tools and a provider that runs it;
              queries go to the provider); off (default)
Settings are what you want on every run. Flags are choices for this run only, and anything that skips a question
  (--approve) is only ever a flag: it is never read from the environment, the config file or a saved session.
Tools are on by default: read_file, list_files, code_search, bash, edit_file and web_fetch (responses API; Linux kernel 5.6+).
  With api = anthropic, chat is text-only. The workspace is the directory mrpip is started in.
  bash's working directory is the workspace, but that is NOT a sandbox: approved commands can reach any path or the network.
--no-tools: text-only chat.
--approve LEVEL: what runs without asking, for this run only. Each action is still shown.
  ask (default): every bash command, file edit and web fetch is shown and happens only if you answer y.
  web: fetch every web_fetch URL without asking. bash and file edits still ask. Risky: a fetched URL can carry
    workspace data out (a page can tell the model to request https://attacker/?q=<your data>) and can reach localhost
    and private-network hosts.
  guarded: also approve file edits and bash commands without asking, unless a guard flags the bash command: recursive rm,
    disk formatting and raw-device writes, git reset --hard, git clean -f, force pushes, recursive chmod/chown of system
    or home directories, shutdown/reboot, fork bombs, and anything it cannot analyse. Flagged commands ask as usual,
    with the reason. The guard is a short denylist, NOT a sandbox and NOT a promise of safety: it cannot see what a
    script, build tool or interpreter does, edits and network access are not checked, and anything the model reads
    can steer it.
  all: approve EVERY bash command, file edit and web fetch without asking. NOTHING IS CHECKED. bash is not sandboxed:
    the model can run any command, reach outside the workspace, change or delete anything you can, and reach the
    network, with nobody checking. Use only where a mistake is cheap to undo.
--resume ID: continue a saved session (ID is its file name without .jsonl, or `last`).
  Session logs hold everything the model saw, including file contents and command output; never the API key.
--verbose: also log API request/response metadata and raw tool inputs and outputs to stderr
  (bash commands, file contents and search results are printed unredacted; the API key never is).
  Without it, each tool line shows the call's inputs with likely credentials replaced by [redacted]: best effort,
  not a security boundary.
--help, -h: print this help and exit.
--version, -V: print the version and exit.
A flag's value may also be written --flag=value.
In chat, /help lists slash commands (/new, /resume, /sessions, /model, /config, /usage, /tools, /compact, /exit).";

/// `--approve` levels, least to most authority (#72). Each includes the ones before it.
const LEVELS: [&str; 4] = ["ask", "web", "guarded", "all"];

#[derive(Debug, Default, PartialEq)]
struct Options {
    no_tools: bool,
    verbose: bool,
    /// One of `LEVELS`; `None` is `ask`.
    approve: Option<&'static str>,
    resume: Option<String>,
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
        "--auto-web-fetch" => "--auto-web-fetch was replaced by --approve web",
        "--purr" => "--purr was replaced by --approve guarded",
        "--dangerously-purr" => "--dangerously-purr was replaced by --approve all",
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
        if !["--no-tools", "--verbose", "--approve", "--resume"].contains(&flag) {
            return Err(usage());
        }
        if seen.iter().any(|seen| seen == flag) {
            return Err(format!("{flag} given more than once"));
        }
        seen.push(flag.to_owned());
        let takes_value = flag == "--approve" || flag == "--resume";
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
            "--approve" => {
                let level =
                    value().and_then(|value| LEVELS.into_iter().find(|level| *level == value));
                options.approve =
                    Some(level.ok_or("--approve requires a level: ask, web, guarded or all")?);
            }
            _ => {
                options.resume = Some(value().ok_or("--resume requires a session id or `last`")?);
            }
        }
    }
    if options.no_tools && options.approve.is_some_and(|level| level != "ask") {
        return Err("--approve needs tools; drop --no-tools".into());
    }
    Ok(Cli::Run(options))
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
    let file = ConfigFile::load()?;
    let max_tokens = max_tokens(&file)?;
    let save = sessions_enabled(&file)?;
    let context_window = context_window(&file)?;
    let web_search = web_search_enabled(&file)?;
    if options.resume.is_some() && !save {
        return Err("--resume needs sessions = on".into());
    }
    // Validate and pin authority before discovery or any inference request.
    let (confirmation, mut prompts) = Approvals::new();
    // Tools are on by default, in the startup directory; the anthropic API is text-only.
    let api = config::api(&file)?;
    let tools = if !options.no_tools && api == Api::Responses {
        let workspace = std::env::current_dir().map_err(|_| "cannot resolve startup workspace")?;
        // Without tools there is nothing to approve.
        let approve = options.approve.unwrap_or("ask");
        let mut registry = ToolRegistry::default();
        register_read_file(&mut registry, &workspace)?;
        register_list_files(&mut registry, &workspace)?;
        register_code_search(&mut registry, &workspace)?;
        register_bash(&mut registry, &workspace)?;
        register_edit_file(&mut registry, &workspace)?;
        register_web_fetch(&mut registry, approve != "ask")?;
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
    let api_name = match config.api {
        Api::Anthropic => "anthropic",
        Api::Responses => "responses",
    };
    // Settings only: the key and auth headers are never written.
    let settings = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "api": api_name,
        "base_url": config.base_url,
        "model": config.model,
        "max_tokens": max_tokens,
        "context_window": context_window,
        "tools": tools.is_some(),
        // Hosted search rides on tool rounds, so it follows --no-tools (#54).
        "web_search": web_search && tools.is_some(),
        "workspace": tools.as_ref().map(|(_, context, _)| &context.workspace),
        // One of `LEVELS`. This run's flag only: never read back on resume.
        "approve": tools.as_ref().map_or("ask", |(.., approve)| approve),
    });
    let (mut history, mut stats) = (Vec::new(), Stats::default());
    let session = match (&options.resume, save) {
        (Some(id), _) => {
            let resumed = chat::resume(id, &settings)?;
            history = resumed.history;
            stats = Stats::resumed(&resumed.usage);
            Some(resumed.session)
        }
        (None, true) => Some(Session::create(settings.clone())?),
        (None, false) => None,
    };
    let style = Style::detect(options.verbose);
    if style.tty {
        let workspace = tools
            .as_ref()
            .map(|(_, context, _)| short_path(&context.workspace));
        let mut info = vec![
            format!("Mr. Pip v{}", env!("CARGO_PKG_VERSION")),
            format!("model      {} ({api_name})", config.model),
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
        match settings["approve"].as_str() {
            Some("all") => {
                info.push("approvals  OFF: ANY bash command runs unasked (--approve all)".into())
            }
            Some("guarded") => info.push(
                "approvals  auto; bash behind a denylist, NOT a sandbox (--approve guarded)".into(),
            ),
            Some("web") => info.push("web_fetch  auto-approved (--approve web)".into()),
            _ => {}
        }
        eprintln!("{}", banner(style.color, &info));
    }
    match (config.api, tools) {
        (Api::Anthropic, _) => {
            let client = AnthropicClient::new(&config.api_key, &config.base_url)?;
            let mut agent = Agent::new(client, config.model, max_tokens);
            agent.set_instructions(chat::system_prompt(None, &session::today()));
            agent.set_history(history);
            run_chat(agent, &mut prompts, style, session, settings, stats).await
        }
        (Api::Responses, tools) => {
            let client = ResponsesClient::new(&config.api_key, &config.base_url)?
                .with_web_search(settings["web_search"] == true);
            let workspace = tools
                .as_ref()
                .map(|(_, context, _)| context.workspace.clone());
            let approve = tools.as_ref().map(|(.., approve)| *approve);
            let mut agent = match tools {
                Some((registry, context, _)) => {
                    Agent::with_tools(client, config.model, max_tokens, registry, context)?
                }
                None => Agent::new(client, config.model, max_tokens),
            };
            let mut prompt = chat::system_prompt(workspace.as_deref(), &session::today());
            if let Some(workspace) = &workspace {
                prompt += chat::approvals(approve.unwrap_or("ask"));
                prompt += &chat::cli_tools(std::env::var_os("PATH").as_deref());
                prompt += &chat::git_snapshot(workspace).await;
                let home = std::env::var_os("HOME").filter(|home| !home.is_empty());
                prompt += &chat::project_instructions(
                    workspace,
                    home.as_deref().map(std::path::Path::new),
                );
            }
            agent.set_instructions(prompt);
            agent.set_history(history);
            run_chat(agent, &mut prompts, style, session, settings, stats).await
        }
    }
}

async fn run_chat<C: ModelClient>(
    mut agent: Agent<C>,
    prompts: &mut Receiver<Prompt>,
    style: Style,
    session: Option<Session>,
    settings: serde_json::Value,
    stats: Stats,
) -> Result<(), Box<dyn std::error::Error>> {
    // Register the signal handler before starting input or sending a request.
    // A detached input thread can block on stdin without blocking runtime exit.
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let shutdown = async move {
        interrupt.recv().await;
    };
    // On a terminal, keystrokes are read raw and edited by the chat loop; the
    // guard restores the terminal on every return path, including errors.
    let (_raw, mut input) = if style.tty {
        (Some(RawMode::enable()?), spawn_keys()?)
    } else {
        (None, spawn_input(io::BufReader::new(io::stdin()))?)
    };
    let mut options = ChatOptions {
        style,
        session,
        settings,
        stats,
    };
    run_chat_with_prompts(
        &mut agent,
        &mut input,
        prompts,
        &mut io::stdout(),
        &mut io::stderr(),
        shutdown,
        &mut options,
    )
    .await?;
    // Commands may have switched sessions (#44); name the current one.
    if let Some(session) = options.session {
        eprintln!("session saved: mrpip --resume {}", session.id);
    }
    Ok(())
}
