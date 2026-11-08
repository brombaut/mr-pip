//! `web_fetch(url)`: GET one http(s) URL after approval and return it as text
//! (#59). No search: the model has to know the URL. Approval is what stops a
//! prompt-injected page from leaking workspace content through a crafted URL.
use crate::tools::{ToolContext, ToolOutcome, ToolRegistry};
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

pub fn register_web_fetch(registry: &mut ToolRegistry) -> Result<(), &'static str> {
    let client = Client::builder()
        .timeout(TIMEOUT)
        .user_agent(concat!("mrpip/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| "cannot build the web_fetch HTTP client")?;
    registry.register::<Input, _, _>(
        "web_fetch",
        include_str!("../prompts/tools/web_fetch.md").trim_end(),
        move |input, context| run(client.clone(), input.url, context),
    )
}

async fn run(client: Client, url: String, context: ToolContext) -> ToolOutcome {
    let url = match Url::parse(url.trim()) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => url,
        _ => return ToolOutcome::error("url must be an absolute http:// or https:// URL"),
    };
    // The parsed form is what gets fetched (IDN hosts show as punycode).
    let action = format!("web_fetch:\nGET {url}");
    if let Some(refused) = ToolOutcome::unless_approved(context.confirm(action).await, "fetch") {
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

/// Elements whose contents are never text.
const SKIPPED: [&str; 5] = ["script", "style", "noscript", "svg", "template"];
/// Elements that start a new line.
const BLOCKS: [&str; 25] = [
    "address",
    "article",
    "aside",
    "blockquote",
    "br",
    "dd",
    "div",
    "dt",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "li",
    "main",
    "nav",
    "p",
    "pre",
    "section",
    "title",
    "tr",
];

/// Rough HTML to text: drops tags, comments and script/style bodies, breaks
/// lines at block elements, decodes common entities, collapses whitespace.
// ponytail: not a real parser; malformed pages can leak markup and <pre> loses
// its indentation. Add an HTML parser crate if pages come out garbled.
fn html_to_text(html: &str) -> String {
    // ASCII lowercasing keeps byte offsets identical to `html`.
    let lower = html.to_ascii_lowercase();
    let (mut text, mut i) = (String::new(), 0);
    while let Some(open) = html[i..].find('<').map(|offset| i + offset) {
        text.push_str(&html[i..open]);
        if html[open..].starts_with("<!--") {
            i = html[open..]
                .find("-->")
                .map_or(html.len(), |end| open + end + 3);
            continue;
        }
        let Some(close) = html[open..].find('>').map(|offset| open + offset) else {
            i = html.len();
            break;
        };
        let tag = &lower[open + 1..close];
        let name = tag.trim_start_matches('/');
        let name = &name[..name
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(name.len())];
        i = close + 1;
        if !tag.starts_with('/') && SKIPPED.contains(&name) {
            let end = format!("</{name}");
            i = lower[i..]
                .find(&end)
                .and_then(|at| lower[i + at..].find('>').map(|gt| i + at + gt + 1))
                .unwrap_or(html.len());
        } else if BLOCKS.contains(&name) {
            text.push('\n');
        } else if matches!(name, "td" | "th") {
            text.push(' ');
        }
    }
    text.push_str(&html[i..]);
    decode_entities(&text)
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn decode_entities(text: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let entity = rest[1..]
            .find(';')
            .filter(|&len| len <= 10)
            .map(|len| &rest[1..1 + len]);
        let decoded = entity.and_then(|entity| match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => entity
                .strip_prefix('#')
                .and_then(|number| match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => number.parse().ok(),
                })
                .and_then(char::from_u32),
        });
        match (entity, decoded) {
            (Some(entity), Some(c)) => {
                out.push(c);
                rest = &rest[entity.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::Cancellation;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};

    #[test]
    fn html_becomes_text() {
        let html = "<!DOCTYPE html><html><head><title>Rust 1.91</title><style>p{x:1}</style>\
            <SCRIPT>alert('<p>no</p>')</SCRIPT></head><body><!-- hidden --><h1>Release&nbsp;notes</h1>\
            <p>Fish &amp; <b>chips</b> &lt;3 &#x1F980; &#65;</p><ul><li>one</li><li>two</li></ul>\
            <table><tr><td>a</td><td>b</td></tr></table></body></html>";
        assert_eq!(
            html_to_text(html),
            "Rust 1.91\nRelease notes\nFish & chips <3 🦀 A\none\ntwo\na b"
        );
        // Unclosed bits never panic or loop.
        assert_eq!(html_to_text("a <b"), "a");
        assert_eq!(html_to_text("a <!-- b"), "a");
        assert_eq!(html_to_text("<script>x"), "");
        assert_eq!(
            decode_entities("&bogus; & &#xZZ; &amp"),
            "&bogus; & &#xZZ; &amp"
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
            let outcome = run(Client::new(), url.into(), context.clone()).await;
            assert!(matches!(outcome, ToolOutcome::Error { .. }), "{url}");
        }
        let outcome = run(Client::new(), "http://127.0.0.1:9/".into(), context).await;
        assert!(matches!(outcome, ToolOutcome::Rejected { .. }));
    }
}
