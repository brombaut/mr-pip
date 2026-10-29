use hey_ben::{
    agent::{Agent, MessagesClient},
    api::AnthropicClient,
    config::{Config, max_tokens_from_env},
    opencode::OpenCodeConfig,
    responses::ResponsesClient,
    terminal::{run_chat, spawn_input},
};
use std::{io, process::ExitCode};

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
    let use_opencode = match args.as_slice() {
        [] => false,
        [flag] if flag == "--opencode" => true,
        [flag] if flag == "--help" || flag == "-h" => {
            println!(
                "Usage: hey-ben [--opencode]\n\nDefault: Anthropic Messages API using ANTHROPIC_API_KEY.\n--opencode: discover OpenCode's default Responses-compatible inference route."
            );
            return Ok(());
        }
        _ => return Err("usage: hey-ben [--opencode] (see --help)".into()),
    };
    let max_tokens = max_tokens_from_env()?;
    if use_opencode {
        let config = OpenCodeConfig::discover().await?;
        let client = ResponsesClient::new(&config.api_key, &config.base_url)?;
        chat(client, config.model, max_tokens).await
    } else {
        let config = Config::from_env()?;
        let client = AnthropicClient::new(&config.api_key)?;
        chat(client, config.model, max_tokens).await
    }
}

async fn chat<C: MessagesClient>(
    client: C,
    model: String,
    max_tokens: u32,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut agent = Agent::new(client, model, max_tokens);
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
