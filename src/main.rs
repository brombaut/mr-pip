use hey_ben::{
    agent::Agent,
    api::AnthropicClient,
    config::{Config, DEFAULT_MAX_TOKENS},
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
    let config = Config::from_env()?;
    let client = AnthropicClient::new(&config.api_key)?;
    let mut agent = Agent::new(client, config.model, DEFAULT_MAX_TOKENS);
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
