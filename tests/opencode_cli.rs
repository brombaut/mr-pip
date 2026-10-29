#![cfg(unix)]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

struct FakeOpenCode(PathBuf);

impl FakeOpenCode {
    fn new(body: &str) -> Self {
        let root = PathBuf::from("/tmp/opencode");
        let root = if root.is_dir() {
            root
        } else {
            std::env::temp_dir()
        };
        let directory = root.join(format!(
            "hey-ben-cli-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&directory).unwrap();
        let executable = directory.join("opencode");
        fs::write(
            &executable,
            format!("#!/bin/sh\n[ \"$*\" = \"api get /api/model/default\" ] || exit 9\n{body}\n"),
        )
        .unwrap();
        fs::set_permissions(executable, fs::Permissions::from_mode(0o700)).unwrap();
        Self(directory)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_hey-ben"));
        command
            .arg("--opencode")
            .env("PATH", &self.0)
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("HEY_BEN_MAX_TOKENS");
        command
    }
}

impl Drop for FakeOpenCode {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn opencode_mode_discovers_route_and_reaches_prompt_without_an_anthropic_key() {
    let fake = FakeOpenCode::new(
        r#"printf '%s' '{"data":{"modelID":"auto","package":"@opencode/ai/providers/openai/responses","settings":{"baseURL":"http://127.0.0.1:9/v1","apiKey":"test-secret"}}}'"#,
    );
    let output = fake.command().output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"You: \n");
    assert!(output.stderr.is_empty());
}

#[tokio::test]
async fn output_budget_override_reaches_responses_wire_request_from_real_binary() {
    use std::{io::Write, process::Stdio};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::body_partial_json};
    let server = MockServer::start().await;
    Mock::given(body_partial_json(
        serde_json::json!({"max_output_tokens": 8192}),
    ))
    .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "id": "resp_budget", "object": "response", "model": "auto", "status": "completed", "output": [{
            "id": "msg_budget", "type": "message", "status": "completed", "role": "assistant", "content": [{
                "type": "output_text", "text": "Budget accepted."
            }]
        }], "usage": {"input_tokens": 1, "output_tokens": 2}
    })))
    .expect(1)
    .mount(&server)
    .await;
    let fake = FakeOpenCode::new(&format!(
        "printf '%s' '{}'",
        serde_json::json!({"data": {"modelID": "auto",
            "package": "@opencode/ai/providers/openai/responses",
            "settings": {"baseURL": format!("{}/v1", server.uri()), "apiKey": "test-secret"}}})
    ));
    let output = tokio::task::spawn_blocking(move || {
        let mut child = fake
            .command()
            .env("HEY_BEN_MAX_TOKENS", "8192")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(b"Hello\n").unwrap();
        child.wait_with_output().unwrap()
    })
    .await
    .unwrap();
    assert!(output.status.success());
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Assistant: Budget accepted."));
}

#[test]
fn failed_discovery_does_not_leak_cli_stderr_or_request_an_anthropic_key() {
    let fake = FakeOpenCode::new("echo private-credential >&2\nexit 1");
    let output = fake.command().output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("OpenCode model discovery failed"));
    assert!(!error.contains("private-credential"));
    assert!(!error.contains("ANTHROPIC_API_KEY"));
}

#[test]
fn unsupported_opencode_provider_is_reported_before_starting_chat() {
    let fake = FakeOpenCode::new(
        r#"printf '%s' '{"data":{"modelID":"test","package":"@opencode/ai/providers/anthropic","settings":{"baseURL":"http://127.0.0.1:9","apiKey":"test-secret"}}}'"#,
    );
    let output = fake.command().output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("requires a default model using the OpenAI Responses API"));
    assert!(!error.contains("test-secret"));
}

#[test]
fn unavailable_opencode_cli_has_an_actionable_error() {
    let output = Command::new(env!("CARGO_BIN_EXE_hey-ben"))
        .arg("--opencode")
        .env("PATH", "")
        .env_remove("ANTHROPIC_API_KEY")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot run opencode"));
}

#[test]
fn help_and_unknown_flags_are_handled_before_loading_credentials() {
    for flag in ["--help", "--unknown"] {
        let output = Command::new(env!("CARGO_BIN_EXE_hey-ben"))
            .arg(flag)
            .env_remove("ANTHROPIC_API_KEY")
            .output()
            .unwrap();
        assert_eq!(output.status.success(), flag == "--help");
        let message = if flag == "--help" {
            &output.stdout
        } else {
            &output.stderr
        };
        assert!(String::from_utf8_lossy(message).contains("hey-ben [--opencode]"));
    }
}
