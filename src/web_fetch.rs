//! `web_fetch(url)`: GET one http(s) URL after approval and return it as text
//! (#59). No search: the model has to know the URL. Approval is what stops a
//! prompt-injected page from leaking workspace content through a crafted URL.
use crate::tools::{Approval, ToolContext, ToolOutcome, ToolRegistry};
use reqwest::{Client, Url};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

pub const TIMEOUT: Duration = Duration::from_secs(30);
/// Bytes downloaded at most; the rest of the body is never read.
pub const MAX_DOWNLOAD_BYTES: usize = 2 * 1024 * 1024;
/// Text returned to the model at most, after HTML is reduced to text.
pub const MAX_TEXT_BYTES: usize = 32 * 1024;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// Absolute http:// or https:// URL.
    url: String,
}

/// `auto_approve` (`--approve web` and above, #63, #72) skips the prompt for this tool
/// only: the flag lives in this handler, so no other tool can see or use it.
pub fn register_web_fetch(
    registry: &mut ToolRegistry,
    auto_approve: bool,
) -> Result<(), &'static str> {
    let client = Client::builder()
        .timeout(TIMEOUT)
        .user_agent(concat!("mrpip/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| "cannot build the web_fetch HTTP client")?;
    registry.register::<Input, _, _>(
        "web_fetch",
        include_str!("../prompts/tools/web_fetch.md").trim_end(),
        move |input, context| run(client.clone(), input.url, context, auto_approve),
    )
}

async fn run(client: Client, url: String, context: ToolContext, auto_approve: bool) -> ToolOutcome {
    let url = match Url::parse(url.trim()) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => url,
        _ => return ToolOutcome::error("url must be an absolute http:// or https:// URL"),
    };
    // The parsed form is what gets fetched (IDN hosts show as punycode).
    let approval = if !auto_approve {
        context.confirm(format!("web_fetch:\nGET {url}")).await
    } else if context.cancellation.is_cancelled() {
        Approval::Cancelled
    } else {
        Approval::Approved
    };
    if let Some(refused) = ToolOutcome::unless_approved(approval, "fetch") {
        return refused;
    }
    tokio::select! {
        outcome = fetch(&client, url) => outcome,
        _ = context.cancellation.cancelled() => ToolOutcome::Interrupted {
            output: Value::Null,
            reason: "cancelled; request dropped".into(),
            side_effects_uncertain: false,
        },
    }
}

async fn fetch(client: &Client, url: Url) -> ToolOutcome {
    let mut response = match client.get(url).send().await {
        Ok(response) => response,
        Err(error) if error.is_timeout() => {
            return ToolOutcome::error(format!("timed out after {} seconds", TIMEOUT.as_secs()));
        }
        Err(_) => return ToolOutcome::error("request failed (connection, TLS or redirect error)"),
    };
    let status = response.status().as_u16();
    let final_url = response.url().to_string();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let html = content_type.contains("html");
    let textual = content_type.is_empty()
        || content_type.starts_with("text/")
        || content_type.contains("json")
        || content_type.contains("xml");
    if !textual {
        return ToolOutcome::error("response is not text, HTML, JSON or XML; no content returned");
    }
    let (mut body, mut truncated) = (Vec::new(), false);
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let room = MAX_DOWNLOAD_BYTES - body.len();
                body.extend_from_slice(&chunk[..chunk.len().min(room)]);
                if chunk.len() > room {
                    truncated = true;
                    break;
                }
            }
            Ok(None) => break,
            Err(error) if error.is_timeout() => {
                return ToolOutcome::error(format!(
                    "timed out after {} seconds",
                    TIMEOUT.as_secs()
                ));
            }
            Err(_) => return ToolOutcome::error("connection failed while reading the response"),
        }
    }
    let raw = String::from_utf8_lossy(&body);
    let mut content = if html {
        html_to_text(&raw)
    } else {
        raw.into_owned()
    };
    if content.len() > MAX_TEXT_BYTES {
        let mut end = MAX_TEXT_BYTES;
        while !content.is_char_boundary(end) {
            end -= 1;
        }
        content.truncate(end);
        truncated = true;
    }
    let output = json!({
        "url": final_url,
        "status": status,
        "content_type": content_type,
        "content": content,
        "truncated": truncated,
    });
    if (200..300).contains(&status) {
        ToolOutcome::Success { output }
    } else {
        ToolOutcome::Failed { output }
    }
}

/// HTML to Markdown with htmd (html5ever underneath). Links stay inline as
/// `[text](url)`, so truncation never strips them and the model can follow
/// them. Footers and non-content elements are dropped; nav is kept, since a
/// docs sidebar is often the only way to find the next page.
fn html_to_text(html: &str) -> String {
    htmd::HtmlToMarkdown::builder()
        .skip_tags(vec![
            "head", "script", "style", "noscript", "svg", "template", "footer",
        ])
        .build()
        .convert(html)
        // Only fails on write errors, which can't happen for a String.
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::Cancellation;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};

    #[test]
    fn html_becomes_text() {
        let html = "<html><head><title>T</title><style>p{x:1}</style><script>alert(1)</script></head>\
            <body><footer>fine print</footer><h1>Release notes</h1><p>Fish &amp; <b>chips</b></p>\
            <pre>fn main() {\n    hi();\n}</pre><a href=\"https://example.com/next\">next</a></body></html>";
        let text = html_to_text(html);
        assert!(
            !["alert", "x:1", "fine print"]
                .iter()
                .any(|s| text.contains(s)),
            "{text}"
        );
        assert!(
            text.contains("# Release notes\n\nFish & **chips**"),
            "{text}"
        );
        assert!(text.contains("    hi();"), "pre keeps indentation: {text}");
        assert!(
            text.contains("[next](https://example.com/next)"),
            "links stay inline: {text}"
        );
    }

    #[tokio::test]
    async fn fetches_text_and_reports_failures() {
        let server = MockServer::start().await;
        let page = format!("<p>{}</p>", "é".repeat(MAX_TEXT_BYTES));
        for (route, response) in [
            (
                "/page",
                ResponseTemplate::new(200).set_body_raw(page, "text/html; charset=utf-8"),
            ),
            (
                "/missing",
                ResponseTemplate::new(404).set_body_raw("gone", "text/plain"),
            ),
            (
                "/image",
                ResponseTemplate::new(200).set_body_raw(vec![0u8; 4], "image/png"),
            ),
        ] {
            Mock::given(path(route))
                .respond_with(response)
                .mount(&server)
                .await;
        }
        let client = Client::new();
        let get = |route: &str| {
            fetch(
                &client,
                Url::parse(&format!("{}{route}", server.uri())).unwrap(),
            )
        };

        let ToolOutcome::Success { output } = get("/page").await else {
            panic!()
        };
        let content = output["content"].as_str().unwrap();
        assert!(content.len() <= MAX_TEXT_BYTES && content.starts_with("éé"));
        assert_eq!(
            (output["truncated"].as_bool(), output["status"].as_u64()),
            (Some(true), Some(200))
        );

        let ToolOutcome::Failed { output } = get("/missing").await else {
            panic!()
        };
        assert_eq!(
            (output["status"].as_u64(), output["content"].as_str()),
            (Some(404), Some("gone"))
        );

        assert!(matches!(get("/image").await, ToolOutcome::Error { .. }));
    }

    #[tokio::test]
    async fn bad_urls_and_missing_approval_fetch_nothing() {
        let context = ToolContext {
            workspace: ".".into(),
            confirmation: None,
            cancellation: Cancellation::default(),
        };
        for url in ["file:///etc/passwd", "not a url", "ftp://example.com"] {
            for auto in [false, true] {
                let outcome = run(Client::new(), url.into(), context.clone(), auto).await;
                assert!(matches!(outcome, ToolOutcome::Error { .. }), "{url}");
            }
        }
        let outcome = run(Client::new(), "http://127.0.0.1:9/".into(), context, false).await;
        assert!(matches!(outcome, ToolOutcome::Rejected { .. }));
    }

    /// #63: with the flag, no confirmation is consulted (there is none here).
    #[tokio::test]
    async fn auto_approve_fetches_without_asking_and_still_fails_and_cancels() {
        let server = MockServer::start().await;
        Mock::given(path("/page"))
            .respond_with(ResponseTemplate::new(200).set_body_raw("hello", "text/plain"))
            .mount(&server)
            .await;
        let context = ToolContext {
            workspace: ".".into(),
            confirmation: None,
            cancellation: Cancellation::default(),
        };
        let page = format!("{}/page", server.uri());

        let outcome = run(Client::new(), page.clone(), context.clone(), true).await;
        let ToolOutcome::Success { output } = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(output["content"], "hello");
        // Same context without the flag: still refused.
        let outcome = run(Client::new(), page.clone(), context.clone(), false).await;
        assert!(matches!(outcome, ToolOutcome::Rejected { .. }));

        // A fetch failure is reported, not hidden (port 9 refuses connections).
        let outcome = run(
            Client::new(),
            "http://127.0.0.1:9/".into(),
            context.clone(),
            true,
        )
        .await;
        assert!(matches!(outcome, ToolOutcome::Error { .. }), "{outcome:?}");
        let outcome = run(
            Client::new(),
            format!("{}/missing", server.uri()),
            context.clone(),
            true,
        )
        .await;
        assert!(matches!(outcome, ToolOutcome::Failed { .. }), "{outcome:?}");

        // Cancelled before it starts: nothing is fetched.
        context.cancellation.cancel();
        let outcome = run(Client::new(), page, context, true).await;
        assert_eq!(outcome, ToolOutcome::not_executed());
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }
}
