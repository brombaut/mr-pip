use hey_ben::{
    agent::{Agent, MessagesClient},
    api::AnthropicClient,
    config::{Api, Config, max_tokens_from_env},
    list_files::register_list_files,
    opencode,
    read_file::register_read_file,
    responses::ResponsesClient,
    terminal::{run_chat, spawn_input},
    tools::{Cancellation, ToolContext, ToolRegistry},
};
use std::{ffi::OsString, io, path::PathBuf, process::ExitCode};

const USAGE: &str = "Usage: hey-ben [--opencode] [--tools [--workspace PATH]]\n\nInference is configured by protocol, not provider:\n  HEY_BEN_API       anthropic (Messages API) or responses (OpenAI Responses API)\n  HEY_BEN_BASE_URL  API root, e.g. https://api.anthropic.com/v1\n  HEY_BEN_API_KEY   credential sent only to HEY_BEN_BASE_URL\n  HEY_BEN_MODEL     model ID\n--opencode: fill those from OpenCode's default Responses route instead of the environment.\n--tools: opt in to read_file and list_files (requires the responses API; Linux kernel 5.6+).\n--workspace PATH: directory authorized for reads (default: startup working directory).\nNo shell or file-write tools. Workspace symlinks and '..' segments are rejected.";

#[derive(Default)]
struct Options {
    opencode: bool,
    tools: bool,
    workspace: Option<PathBuf>,
}

fn options(args: Vec<OsString>) -> Result<Options, &'static str> {
    let mut options = Options::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--opencode" && !options.opencode {
            options.opencode = true;
        } else if arg == "--tools" && !options.tools {
            options.tools = true;
        } else if arg == "--workspace" && options.workspace.is_none() {
            let path = args
                .next()
                .filter(|path| !path.is_empty() && !path.to_string_lossy().starts_with("--"))
                .ok_or("--workspace requires a nonempty directory path")?;
            options.workspace = Some(path.into());
        } else {
            return Err("usage: hey-ben [--opencode] [--tools [--workspace PATH]] (see --help)");
        }
    }
    if options.workspace.is_some() && !options.tools {
        return Err("--workspace requires --tools");
    }
    Ok(options)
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
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if matches!(args.as_slice(), [flag] if flag == "--help" || flag == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    let options = options(args)?;
    let max_tokens = max_tokens_from_env()?;
    // Validate and pin authority before discovery or any inference request.
    let tools = if options.tools {
        let workspace = match options.workspace {
            Some(workspace) => workspace,
            None => std::env::current_dir().map_err(|_| "cannot resolve startup workspace")?,
        };
        let mut registry = ToolRegistry::default();
        register_read_file(&mut registry, &workspace)?;
        register_list_files(&mut registry, &workspace)?;
        Some((
            registry,
            ToolContext {
                workspace,
                confirmation: None,
                cancellation: Cancellation::default(),
            },
        ))
    } else {
        None
    };
    let config = if options.opencode {
        opencode::discover().await?
    } else {
        Config::from_env()?
    };
    match (config.api, tools) {
        (Api::Anthropic, Some(_)) => {
            Err("--tools requires HEY_BEN_API=responses; the anthropic API is text-only".into())
        }
        (Api::Anthropic, None) => {
            let client = AnthropicClient::new(&config.api_key, &config.base_url)?;
            chat(Agent::new(client, config.model, max_tokens)).await
        }
        (Api::Responses, tools) => {
            let client = ResponsesClient::new(&config.api_key, &config.base_url)?;
            let agent = match tools {
                Some((registry, context)) => {
                    Agent::with_tools(client, config.model, max_tokens, registry, context)?
                }
                None => Agent::new(client, config.model, max_tokens),
            };
            chat(agent).await
        }
    }
}

async fn chat<C: MessagesClient>(mut agent: Agent<C>) -> Result<(), Box<dyn std::error::Error>> {
    // Register the signal handler before starting input or sending a request.
    // A detached input thread can block on stdin without blocking runtime exit.
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let shutdown = async move {
        interrupt.recv().await;
    };
    let mut input = spawn_input(io::BufReader::new(io::stdin()))?;
    run_chat(
        &mut agent,
        &mut input,
        &mut io::stdout(),
        &mut io::stderr(),
        shutdown,
    )
    .await?;
    Ok(())
}
