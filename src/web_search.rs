//! `web_search(query)`: a client-side search that works on any provider (#59).
//! Queries go to Exa's public MCP endpoint, which needs no API key. No
//! approval: it only reads, but the query itself leaves the machine.
use crate::tools::{ToolContext, ToolOutcome, ToolRegistry};
use crate::web_fetch::truncate;
use reqwest::Client;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

const ENDPOINT: &str = "https://mcp.exa.ai/mcp";
pub const TIMEOUT: Duration = Duration::from_secs(30);
pub const RESULTS: u8 = 5;
/// Text returned to the model at most.
pub const MAX_TEXT_BYTES: usize = 16 * 1024;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// What to search for, in plain words.
    query: String,
}

pub fn register_web_search(registry: &mut ToolRegistry) -> Result<(), &'static str> {
    let client = Client::builder()
        .timeout(TIMEOUT)
        .user_agent(concat!("mrpip/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| "cannot build the web_search HTTP client")?;
    registry.register::<Input, _, _>(
        "web_search",
        include_str!("../prompts/tools/web_search.md").trim_end(),
        move |input, context| run(client.clone(), input.query, context),
    )
}

async fn run(client: Client, query: String, context: ToolContext) -> ToolOutcome {
    tokio::select! {
        outcome = search(&client, &query) => outcome,
        _ = context.cancellation.cancelled() => ToolOutcome::Interrupted {
            output: Value::Null,
            reason: "cancelled; request dropped".into(),
            side_effects_uncertain: false,
        },
    }
}

async fn search(client: &Client, query: &str) -> ToolOutcome {
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": "web_search_exa", "arguments": {"query": query, "numResults": RESULTS}}});
    let response = client
        .post(ENDPOINT)
        .header("accept", "application/json, text/event-stream")
        .json(&request)
        .send()
        .await;
    let body = match response {
        Ok(response) if response.status().is_success() => response.text().await,
        Ok(response) => {
            return ToolOutcome::error(format!(
                "the search service returned HTTP {}",
                response.status().as_u16()
            ));
        }
        Err(error) => Err(error),
    };
    let Ok(body) = body else {
        return ToolOutcome::error("search request failed (connection or timeout)");
    };
    match results(&body) {
        Some(mut results) => {
            let truncated = truncate(&mut results, MAX_TEXT_BYTES);
            ToolOutcome::Success {
                output: json!({"results": results, "truncated": truncated}),
            }
        }
        None => ToolOutcome::error("the search service returned no results"),
    }
}

/// The result text from an MCP reply, sent either as plain JSON or as one
/// server-sent `data:` line.
fn results(body: &str) -> Option<String> {
    body.lines()
        .map(|line| line.strip_prefix("data:").unwrap_or(line).trim())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find_map(|reply| {
            reply["result"]["content"][0]["text"]
                .as_str()
                .map(str::to_owned)
        })
}

#[cfg(test)]
mod tests {
    use super::results;

    #[test]
    fn reads_results_from_sse_and_plain_json() {
        let json = r#"{"result":{"content":[{"type":"text","text":"Title: A"}]}}"#;
        assert_eq!(results(json).as_deref(), Some("Title: A"));
        let sse = format!("event: message\ndata: {json}\n\n");
        assert_eq!(results(&sse).as_deref(), Some("Title: A"));
        assert_eq!(results(r#"data: {"error":{"message":"x"}}"#), None);
    }
}
