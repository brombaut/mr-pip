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
            .env_remove("HEY_BEN_API_KEY")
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
    let request = server.received_requests().await.unwrap().pop().unwrap();
    let body: serde_json::Value = request.body_json().unwrap();
    assert!(
        body.get("tools").is_none(),
        "text mode must not advertise tools"
    );
}

#[tokio::test]
#[cfg(target_os = "linux")]
async fn real_binary_read_file_roundtrip_with_explicit_and_default_workspace() {
    use serde_json::{Value, json};
    use std::{
        io::Write,
        process::Stdio,
        sync::{Arc, atomic::AtomicUsize},
    };
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
    for explicit in [true, false] {
        let server = MockServer::start().await;
        let reasoning = json!({"type":"reasoning", "id":"rs_read", "summary":[], "encrypted_content":"opaque-signature"});
        let calls: Vec<Value> = [("good", "fixture.txt"), ("bad", "../outside-private"), ("missing", "absent")].into_iter().map(|(id, path)| json!({"type":"function_call", "id":format!("fc_{id}"), "call_id":id, "name":"read_file", "arguments":json!({"path":path}).to_string()})).collect();
        let mut first = vec![reasoning.clone()];
        first.extend(calls.clone());
        let text = json!({"type":"message", "id":"msg", "role":"assistant", "content":[{"type":"output_text", "text":"READ_OK"}]});
        let count = Arc::new(AtomicUsize::new(0));
        let index = count.clone();
        Mock::given(method("POST")).respond_with(move |_: &wiremock::Request| {
            let output = if index.fetch_add(1, Ordering::SeqCst) == 0 { first.clone() } else { vec![text.clone()] };
            ResponseTemplate::new(200).set_body_json(json!({"id":"resp", "object":"response", "status":"completed", "model":"auto", "output":output, "usage":{"input_tokens":1,"output_tokens":1}}))
        }).expect(3).mount(&server).await;
        let fake = FakeOpenCode::new(&format!(
            "printf '%s' '{}'",
            json!({"data":{"modelID":"auto", "package":"@opencode/ai/providers/openai/responses", "settings":{"baseURL":server.uri(), "apiKey":"test-key"}}})
        ));
        let workspace = fake.0.join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("fixture.txt"), "synthetic-🦀-marker").unwrap();
        let output = tokio::task::spawn_blocking(move || {
            let mut command = fake.command();
            command.arg("--tools");
            if explicit {
                command.args([std::ffi::OsStr::new("--workspace"), workspace.as_os_str()]);
            } else {
                command.current_dir(&workspace);
            }
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(b"Read fixture\nContinue\n")
                .unwrap();
            child.wait_with_output().unwrap()
        })
        .await
        .unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&output.stderr),
            "tool: read_file path=\"fixture.txt\"\nresult: ok (21 bytes)\ntool: read_file path=\"../outside-private\"\nerror: tool failed (details withheld)\ntool: read_file path=\"absent\"\nerror: tool failed (details withheld)\n"
        );
        assert_eq!(
            String::from_utf8(output.stdout)
                .unwrap()
                .matches("Assistant: READ_OK")
                .count(),
            2
        );
        assert_eq!(count.load(Ordering::SeqCst), 3);
        let requests = server.received_requests().await.unwrap();
        let bodies: Vec<Value> = requests
            .iter()
            .map(|request| request.body_json().unwrap())
            .collect();
        for body in &bodies {
            assert_eq!(body["tools"].as_array().unwrap().len(), 5);
            assert_eq!(body["tools"][0]["name"], "read_file");
            assert_eq!(body["tools"][1]["name"], "list_files");
            assert_eq!(body["tools"][2]["name"], "code_search");
            assert_eq!(body["tools"][3]["name"], "bash");
            assert_eq!(body["tools"][4]["name"], "edit_file");
            assert_eq!(
                body["tools"][0]["parameters"]["additionalProperties"],
                false
            );
        }
        for body in &bodies[1..] {
            assert_eq!(body["input"][1], reasoning);
            assert_eq!(&body["input"].as_array().unwrap()[2..5], &calls);
            let outputs: Vec<_> = body["input"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|v| v["type"] == "function_call_output")
                .collect();
            assert_eq!(
                outputs
                    .iter()
                    .map(|v| v["call_id"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                ["good", "bad", "missing"]
            );
            let outcomes: Vec<Value> = outputs
                .iter()
                .map(|v| serde_json::from_str(v["output"].as_str().unwrap()).unwrap())
                .collect();
            assert_eq!(
                outcomes[0],
                json!({"status":"success", "output":{"content":"synthetic-🦀-marker", "truncated":false}})
            );
            assert_eq!(outcomes[1]["status"], "error");
            assert_eq!(outcomes[2]["status"], "error");
            assert!(
                outcomes[2]["message"]
                    .as_str()
                    .unwrap()
                    .contains("not found")
            );
            assert!(!outcomes[1].to_string().contains("outside-private"));
        }
    }
}

#[tokio::test]
#[cfg(target_os = "linux")]
async fn real_binary_list_then_read_roundtrip_and_recoverable_listing_errors() {
    use serde_json::{Value, json};
    use std::{
        io::Write,
        process::Stdio,
        sync::{Arc, atomic::AtomicUsize},
    };
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
    for explicit in [true, false] {
        let server = MockServer::start().await;
        let reasoning = json!({"type":"reasoning", "id":"rs_list", "summary":[], "encrypted_content":"opaque-list-signature"});
        let calls: Vec<Value> = [
            ("root", json!({})),
            ("sub", json!({"path":"nested"})),
            ("bad", json!({"path":"../outside-private"})),
            ("missing", json!({"path":"absent"})),
            ("non-dir", json!({"path":"nested/fixture.txt"})),
        ]
        .into_iter()
        .map(|(id, input)| {
            json!({"type":"function_call", "id":format!("fc_{id}"), "call_id":id,
                "name":"list_files", "arguments":input.to_string()})
        })
        .collect();
        let mut first = vec![reasoning.clone()];
        first.extend(calls.clone());
        let read = json!({"type":"function_call", "id":"fc_read", "call_id":"read", "name":"read_file", "arguments":"{\"path\":\"nested/fixture.txt\"}"});
        let read_for_mock = read.clone();
        let count = Arc::new(AtomicUsize::new(0));
        let index = count.clone();
        Mock::given(method("POST")).respond_with(move |_: &wiremock::Request| {
            let output = match index.fetch_add(1, Ordering::SeqCst) {
                0 => first.clone(),
                1 => vec![read_for_mock.clone()],
                _ => vec![json!({"type":"message", "id":"msg_list", "role":"assistant", "content":[{"type":"output_text", "text":"LIST_READ_OK"}]})],
            };
            ResponseTemplate::new(200).set_body_json(json!({"id":"resp_list", "object":"response", "status":"completed", "model":"auto", "output":output, "usage":{"input_tokens":1,"output_tokens":1}}))
        }).expect(4).mount(&server).await;
        let fake = FakeOpenCode::new(&format!(
            "printf '%s' '{}'",
            json!({"data":{"modelID":"auto", "package":"@opencode/ai/providers/openai/responses", "settings":{"baseURL":server.uri(), "apiKey":"test-key"}}})
        ));
        let workspace = fake.0.join("workspace");
        fs::create_dir_all(workspace.join("nested/empty")).unwrap();
        fs::write(
            workspace.join("nested/fixture.txt"),
            "synthetic-list-marker",
        )
        .unwrap();
        std::os::unix::fs::symlink("/outside-private", workspace.join("escape")).unwrap();
        let output = tokio::task::spawn_blocking(move || {
            let mut command = fake.command();
            command.arg("--tools").current_dir(&workspace);
            if explicit {
                command.arg("--workspace").arg(&workspace);
            }
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(b"List then read\nContinue\n")
                .unwrap();
            child.wait_with_output().unwrap()
        })
        .await
        .unwrap();
        assert!(output.status.success());
        let diagnostics = String::from_utf8_lossy(&output.stderr);
        assert!(diagnostics.starts_with("tool: list_files path=\".\"\nresult: ok (3 entries)\n"));
        assert!(
            diagnostics
                .contains("tool: read_file path=\"nested/fixture.txt\"\nresult: ok (21 bytes)\n")
        );
        assert_eq!(
            diagnostics
                .matches("error: tool failed (details withheld)")
                .count(),
            3
        );
        assert!(!diagnostics.contains("synthetic-list-marker"));
        assert!(!diagnostics.contains("opaque-list-signature"));
        assert_eq!(
            String::from_utf8(output.stdout)
                .unwrap()
                .matches("Assistant: LIST_READ_OK")
                .count(),
            2
        );
        assert_eq!(count.load(Ordering::SeqCst), 4);
        let bodies: Vec<Value> = server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .map(|r| r.body_json().unwrap())
            .collect();
        for body in &bodies {
            let tools = body["tools"].as_array().unwrap();
            assert_eq!(
                tools
                    .iter()
                    .map(|t| t["name"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                [
                    "read_file",
                    "list_files",
                    "code_search",
                    "bash",
                    "edit_file"
                ]
            );
            assert_eq!(tools[1]["parameters"]["properties"]["path"]["default"], ".");
            assert_eq!(tools[1]["parameters"]["additionalProperties"], false);
        }
        for (index, body) in bodies.iter().enumerate().skip(1) {
            let input = body["input"].as_array().unwrap();
            assert_eq!(input[1], reasoning);
            assert_eq!(&input[2..7], &calls);
            let outputs: Vec<_> = input
                .iter()
                .filter(|v| v["type"] == "function_call_output")
                .collect();
            let ids: Vec<_> = outputs
                .iter()
                .map(|v| v["call_id"].as_str().unwrap())
                .collect();
            assert_eq!(
                ids,
                if index == 1 {
                    vec!["root", "sub", "bad", "missing", "non-dir"]
                } else {
                    vec!["root", "sub", "bad", "missing", "non-dir", "read"]
                }
            );
            let outcomes: Vec<Value> = outputs
                .iter()
                .map(|v| serde_json::from_str(v["output"].as_str().unwrap()).unwrap())
                .collect();
            let expected = json!({"status":"success", "output":{"entries":["nested/", "nested/empty/", "nested/fixture.txt"], "truncated":false}});
            assert_eq!(outcomes[0], expected);
            assert_eq!(
                outcomes[1],
                json!({"status":"success", "output":{"entries":["nested/empty/", "nested/fixture.txt"], "truncated":false}})
            );
            for outcome in &outcomes[2..5] {
                assert_eq!(outcome["status"], "error");
                assert!(!outcome.to_string().contains("outside-private"));
            }
            if index > 1 {
                assert!(input.contains(&read));
                assert_eq!(
                    outcomes[5],
                    json!({"status":"success", "output":{"content":"synthetic-list-marker", "truncated":false}})
                );
            }
        }
    }
}

#[test]
fn invalid_tool_flags_and_workspaces_fail_before_discovery_without_leaking_paths() {
    for args in [
        vec!["--workspace", "outside-private"],
        vec!["--opencode", "--tools", "--workspace"],
        vec!["--opencode", "--tools", "--workspace", ""],
        vec!["--opencode", "--tools", "--tools"],
        vec![
            "--opencode",
            "--tools",
            "--workspace",
            "/missing-outside-private",
        ],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_hey-ben"))
            .args(args)
            .env("PATH", "")
            .env_remove("HEY_BEN_API_KEY")
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(!error.contains("outside-private"));
        assert!(
            !error.contains("cannot run opencode"),
            "validation must precede discovery"
        );
        assert!(!error.contains("HEY_BEN_API_KEY"));
    }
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
    assert!(!error.contains("HEY_BEN_API_KEY"));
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
        .env_remove("HEY_BEN_API_KEY")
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
            .env_remove("HEY_BEN_API_KEY")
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
