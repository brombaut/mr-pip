#![cfg(unix)]

use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

/// A disposable directory used as `$HOME` (so no real ~/.mrpip/config is read)
/// and as the parent of test workspaces. Settings come from env; `api` is left to
/// its default, responses.
struct Scratch(PathBuf, String);

impl Scratch {
    fn new(base_url: &str) -> Self {
        let root = PathBuf::from("/tmp/opencode");
        let root = if root.is_dir() {
            root
        } else {
            std::env::temp_dir()
        };
        let directory = root.join(format!(
            "mrpip-cli-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&directory).unwrap();
        Self(directory, base_url.to_owned())
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mrpip"));
        // In the scratch directory, so no repo `.mrpip/config` is read (#137).
        command
            .current_dir(&self.0)
            .env("HOME", &self.0)
            .env_remove("MRPIP_API")
            .env("MRPIP_BASE_URL", &self.1)
            .env("MRPIP_API_KEY", "test-key")
            .env("MRPIP_MODEL", "auto")
            .env_remove("MRPIP_MAX_TOKENS")
            .env("MRPIP_SESSIONS", "off");
        command
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The bodies of the inference requests the binary sent, in order: the
/// startup model check's `GET /models` (#111) has none and is skipped.
async fn bodies(server: &wiremock::MockServer) -> Vec<serde_json::Value> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|request| request.method == wiremock::http::Method::POST)
        .map(|request| request.body_json().unwrap())
        .collect()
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
    let fake = Scratch::new(&format!("{}/v1", server.uri()));
    // Project instructions are tools-only (#57).
    fs::create_dir_all(fake.0.join(".agents")).unwrap();
    fs::write(fake.0.join(".agents/AGENTS.md"), "user-wide-rule").unwrap();
    let output = tokio::task::spawn_blocking(move || {
        let mut child = fake
            .command()
            .env("MRPIP_MAX_TOKENS", "8192")
            .arg("--no-tools")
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
    let body = bodies(&server).await.pop().unwrap();
    assert!(
        body.get("tools").is_none(),
        "--no-tools must not advertise tools"
    );
    let instructions = body["instructions"].as_str().unwrap();
    assert!(instructions.starts_with("You are Mr. Pip"));
    assert!(instructions.contains("Tools are off") && !instructions.contains("# Tools"));
    assert!(!instructions.contains("user-wide-rule"));
}

#[test]
fn version_prints_without_credentials() {
    for flag in ["--version", "-V"] {
        let output = Command::new(env!("CARGO_BIN_EXE_mrpip"))
            .arg(flag)
            .env_remove("MRPIP_API_KEY")
            .env("HOME", "/nonexistent-mrpip-home")
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            format!("mrpip {}\n", env!("CARGO_PKG_VERSION"))
        );
    }
}

#[tokio::test]
#[cfg(target_os = "linux")]
async fn real_binary_read_file_roundtrip_with_and_without_git() {
    use serde_json::{Value, json};
    use std::{
        io::Write,
        process::Stdio,
        sync::{Arc, atomic::AtomicUsize},
    };
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
    for no_git in [true, false] {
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
        let fake = Scratch::new(&server.uri());
        let workspace = fake.0.join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("fixture.txt"), "synthetic-🦀-marker").unwrap();
        let place = format!("- Workspace (tools run here): {}\n", workspace.display());
        let output = tokio::task::spawn_blocking(move || {
            // No flag at all: tools are on by default.
            let mut command = fake.command();
            command.current_dir(&workspace);
            if no_git {
                // git missing from PATH must not fail startup (#58).
                command.env("PATH", "/nonexistent");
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
        let bodies = bodies(&server).await;
        for body in &bodies {
            // The system prompt goes with every request, with the tool rules.
            let instructions = body["instructions"].as_str().unwrap();
            assert!(instructions.starts_with("You are Mr. Pip"));
            assert!(instructions.contains("# Tools\n") && instructions.contains(&place));
            assert!(instructions.contains(
                "\n- Approvals: the user approves each bash, edit_file and web_fetch call, and each file read outside the workspace; remember notes, edits to AGENTS.md or CLAUDE.md and your own config run without asking.\n- CLI tools found on PATH: "
            ));
            assert!(instructions.ends_with("\n- Git: not a git repository"));
            assert_eq!(body["tools"].as_array().unwrap().len(), 7);
            assert_eq!(body["tools"][0]["name"], "read_file");
            assert_eq!(body["tools"][1]["name"], "list_files");
            assert_eq!(body["tools"][2]["name"], "code_search");
            assert_eq!(body["tools"][3]["name"], "web_fetch");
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
    {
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
        let fake = Scratch::new(&server.uri());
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
            command.current_dir(&workspace);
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
        let bodies = bodies(&server).await;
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
                    "web_fetch",
                    "remember",
                    "goals",
                    "delegate"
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
fn invalid_flags_fail_before_settings_with_a_specific_message_and_without_leaking_values() {
    for (args, expected) in [
        (vec!["outside-private"], "usage: mrpip [--no-tools]"),
        (vec!["--unknown=outside-private"], "usage: mrpip"),
        (
            vec!["--no-tools", "--no-tools"],
            "--no-tools given more than once",
        ),
        (
            vec!["--verbose", "--verbose"],
            "--verbose given more than once",
        ),
        (
            vec!["--verbose=outside-private"],
            "--verbose takes no value",
        ),
        (vec!["--purr=outside-private"], "--purr takes no value"),
        (vec!["--purr", "--purr"], "--purr given more than once"),
        (
            vec!["--purr", "--dangerously-purr"],
            "give --purr or --dangerously-purr, not both",
        ),
        (
            vec!["--dangerously-purr", "--purr"],
            "give --purr or --dangerously-purr, not both",
        ),
        (
            vec!["--no-tools", "--purr"],
            "--purr and --dangerously-purr need tools; drop --no-tools",
        ),
        (
            vec!["--dangerously-purr", "--no-tools"],
            "--purr and --dangerously-purr need tools",
        ),
        // The short-lived --approve flag (#72) is gone, with no replacement message.
        (vec!["--approve", "guarded"], "usage: mrpip"),
        (vec!["--resume"], "--resume requires a session id or `last`"),
        (vec!["--resume="], "--resume requires"),
        (
            vec!["--resume", "a", "--resume", "b"],
            "--resume given more than once",
        ),
        // Removed in #72: each says what replaced it.
        (
            vec!["--tools"],
            "--tools was removed: tools are on by default",
        ),
        (
            vec!["--workspace", "outside-private"],
            "--workspace was removed",
        ),
        (
            vec!["--workspace=outside-private"],
            "--workspace was removed",
        ),
        (vec!["--auto-web-fetch"], "--auto-web-fetch was removed"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_mrpip"))
            .args(&args)
            .env("HOME", "/nonexistent-mrpip-home")
            .env_remove("MRPIP_API_KEY")
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(expected), "{args:?}: {error}");
        assert!(!error.contains("outside-private"));
        assert!(
            !error.contains("MRPIP_API_KEY"),
            "flag and workspace validation must precede settings"
        );
    }
}

#[test]
fn help_and_unknown_flags_are_handled_before_loading_credentials() {
    for flag in ["--help", "--unknown"] {
        let output = Command::new(env!("CARGO_BIN_EXE_mrpip"))
            .arg(flag)
            .env_remove("MRPIP_API_KEY")
            .env("HOME", "/nonexistent-mrpip-home")
            .output()
            .unwrap();
        assert_eq!(output.status.success(), flag == "--help");
        let message = if flag == "--help" {
            &output.stdout
        } else {
            &output.stderr
        };
        let message = String::from_utf8_lossy(message);
        assert!(message.contains(
            "mrpip [--no-tools] [--purr | --dangerously-purr] [--resume ID] [--crew NAME] [--verbose]"
        ));
        if flag == "--help" {
            assert!(
                message
                    .contains("--purr: approve file edits, web fetches, notes and bash commands")
            );
            assert!(message.contains("NOT a sandbox and NOT a promise of safety"));
            assert!(message.contains("--dangerously-purr: approve EVERY bash command"));
            assert!(!message.contains("--approve") && !message.contains("--workspace"));
        }
    }
}

#[test]
fn help_and_version_are_recognised_anywhere_on_the_command_line() {
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_mrpip"))
            .args(args)
            .env_remove("MRPIP_API_KEY")
            .env("HOME", "/nonexistent-mrpip-home")
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}");
        assert!(output.stderr.is_empty(), "{args:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    for args in [
        &["--verbose", "--help"][..],
        &["-h", "--no-tools"],
        &["--dangerously-purr", "--help"],
        // Help wins over --version and over an argument that would be an error.
        &["--version", "--help"],
        &["--unknown", "-h"],
    ] {
        assert!(
            run(args).starts_with("Usage: mrpip [--no-tools]"),
            "{args:?}"
        );
    }
    for args in [&["--verbose", "--version"][..], &["-V", "--resume", "last"]] {
        assert_eq!(run(args), format!("mrpip {}\n", env!("CARGO_PKG_VERSION")));
    }
}

#[tokio::test]
#[cfg(target_os = "linux")]
async fn sessions_are_logged_live_privately_without_the_key_and_resume_replays_history() {
    use serde_json::{Value, json};
    use std::{
        io::Write,
        os::unix::fs::PermissionsExt,
        process::Stdio,
        sync::{Arc, atomic::AtomicUsize},
    };
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
    let server = MockServer::start().await;
    let call = json!({"type":"function_call", "id":"fc_1", "call_id":"c1", "name":"read_file", "arguments":json!({"path":"fixture.txt"}).to_string()});
    let text = json!({"type":"message", "id":"msg", "role":"assistant", "content":[{"type":"output_text", "text":"SESSION_OK"}]});
    let count = Arc::new(AtomicUsize::new(0));
    let index = count.clone();
    Mock::given(method("POST")).respond_with(move |_: &wiremock::Request| {
        let output = if index.fetch_add(1, Ordering::SeqCst) == 0 { call.clone() } else { text.clone() };
        ResponseTemplate::new(200).set_body_json(json!({"id":"resp", "object":"response", "status":"completed", "model":"auto", "output":[output], "usage":{"input_tokens":1,"output_tokens":1}}))
    }).mount(&server).await;
    let scratch = Arc::new(Scratch::new(&server.uri()));
    let workspace = scratch.0.join("workspace");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join("fixture.txt"), "synthetic-marker").unwrap();
    let run = |args: &'static [&'static str], input: &'static [u8]| {
        let (scratch, workspace) = (scratch.clone(), workspace.clone());
        tokio::task::spawn_blocking(move || {
            let mut child = scratch
                .command()
                .env("MRPIP_SESSIONS", "on")
                .args(args)
                .current_dir(&workspace)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(input).unwrap();
            child.wait_with_output().unwrap()
        })
    };
    let output = run(&[], b"Read fixture\n").await.unwrap();
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    let id = stderr
        .lines()
        .last()
        .and_then(|line| line.strip_prefix("session saved: mrpip --resume "))
        .unwrap()
        .to_owned();
    let dir = scratch.0.join(".mrpip/sessions");
    let file = dir.join(format!("{id}.jsonl"));
    assert_eq!(
        fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let log = fs::read_to_string(&file).unwrap();
    assert!(
        !log.contains("test-key"),
        "the API key must never be logged"
    );
    assert!(!log.to_ascii_lowercase().contains("authorization"));
    let lines: Vec<Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let types: Vec<&str> = lines
        .iter()
        .map(|line| line["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        types,
        [
            "session_start",
            "user",
            "request",
            "response",
            "tool_call",
            "tool_result",
            "request",
            "response",
            "turn"
        ]
    );
    assert!(lines.iter().all(|line| line["ts"].is_u64()));
    assert_eq!(lines[0]["api"], "responses");
    assert_eq!(lines[0]["tools"], true);
    assert_eq!(lines[5]["outcome"]["output"]["content"], "synthetic-marker");
    assert_eq!(lines[8]["status"], "ok");
    assert_eq!(lines[8]["items"].as_array().unwrap().len(), 4);

    // A tools session can't be resumed with --no-tools; a loose sessions dir is refused.
    let output = run(&["--no-tools", "--resume", "last"], b"").await.unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("used tools"));
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    let output = run(&["--resume=last"], b"").await.unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("chmod"));
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();

    // Resume appends to the same file and sends the saved history first.
    let output = run(&["--resume", "last"], b"Again\n").await.unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Assistant: SESSION_OK"));
    let body = bodies(&server).await.pop().unwrap().to_string();
    for earlier in [
        "Read fixture",
        "function_call_output",
        "synthetic-marker",
        "Again",
    ] {
        assert!(body.contains(earlier), "resumed request lacks {earlier}");
    }
    let log = fs::read_to_string(&file).unwrap();
    assert!(log.lines().any(|line| line.contains(r#""type":"resume""#)));
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
}

#[tokio::test]
async fn slash_commands_switch_sessions_and_models_and_are_logged() {
    use serde_json::json;
    use std::{io::Write, process::Stdio};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
    let server = MockServer::start().await;
    let text = json!({"type":"message", "id":"msg", "role":"assistant", "content":[{"type":"output_text", "text":"OK"}]});
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":"resp", "object":"response", "status":"completed", "model":"auto", "output":[text], "usage":{"input_tokens":1,"output_tokens":1}})))
        .mount(&server)
        .await;
    let scratch = Scratch::new(&server.uri());
    let run = |input: String| {
        let mut child = scratch
            .command()
            .env("MRPIP_SESSIONS", "on")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let stderr = String::from_utf8(output.stderr).unwrap();
        let id = stderr
            .lines()
            .last()
            .and_then(|line| line.strip_prefix("session saved: mrpip --resume "))
            .unwrap()
            .to_owned();
        (stderr, id)
    };
    let (_, first) = run("first\n".into());
    let (stderr, last) = run(format!(
        "/resume {first}\n/model m2\nsecond\n/config\n/new\nthird\n/sessions\n/exit\nignored\n"
    ));
    for expected in [
        format!("resumed {first} (2 items)"),
        "model is now m2".into(),
        "model      m2".into(),
        format!("session    {first}"),
        format!("{first}  first"),
        format!("* {last}  third"),
    ] {
        assert!(stderr.contains(&expected), "{expected}: {stderr}");
    }
    assert!(!stderr.contains("test-key"));
    let bodies = bodies(&server).await;
    assert_eq!(bodies.len(), 3, "/exit stops before `ignored`");
    // History only: the system prompt has these words too.
    let second = bodies[1]["input"].to_string();
    assert!(second.contains("first") && second.contains("second"));
    assert_eq!(bodies[1]["model"], "m2");
    assert!(bodies[0]["tools"].is_array(), "tools are on by default");
    // `/new` starts empty, still on the switched model.
    assert!(!bodies[2]["input"].to_string().contains("first"));
    assert_eq!(bodies[2]["model"], "m2");
    // Three files: the first, the one `/resume` left (it got the command), and `/new`'s.
    let dir = scratch.0.join(".mrpip/sessions");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
    let log = fs::read_to_string(dir.join(format!("{first}.jsonl"))).unwrap();
    for line in [
        r#""type":"resume""#,
        r#""text":"/model m2""#,
        r#""text":"/new""#,
    ] {
        assert!(log.contains(line), "{line}: {log}");
    }
    assert!(!log.contains("test-key"));
}

/// #54: `web_search = hosted` declares the provider's hosted tool; a search it ran
/// shows as one tool line with its query, and the item is replayed next turn.
#[tokio::test]
#[cfg(target_os = "linux")]
async fn real_binary_hosted_web_search_is_declared_shown_and_replayed() {
    use serde_json::json;
    use std::{io::Write, process::Stdio};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
    let server = MockServer::start().await;
    let search = json!({"type":"web_search_call", "id":"ws_1", "status":"completed",
        "action":{"type":"search", "query":"shown-query-marker"}});
    let text = json!({"type":"message", "id":"msg", "role":"assistant", "content":[{"type":"output_text",
        "text":"FOUND", "annotations":[{"type":"url_citation", "url":"https://example.com", "title":"t", "start_index":0, "end_index":5}]}]});
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"id":"resp", "object":"response",
            "status":"completed", "model":"auto", "output":[search, text],
            "usage":{"input_tokens":1,"output_tokens":1}}),
        ))
        .expect(2)
        .mount(&server)
        .await;
    let fake = Scratch::new(&server.uri());
    let workspace = fake.0.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let output = tokio::task::spawn_blocking(move || {
        let mut child = fake
            .command()
            .env("MRPIP_WEB_SEARCH", "hosted")
            .current_dir(&workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"Look it up\nAgain\n")
            .unwrap();
        child.wait_with_output().unwrap()
    })
    .await
    .unwrap();
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        stderr,
        "tool: web_search query=\"shown-query-marker\"\nresult: ok\n".repeat(2)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Assistant: FOUND"));
    let bodies = bodies(&server).await;
    for body in &bodies {
        let tools = body["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 8);
        assert_eq!(tools[7], json!({"type":"web_search"}));
    }
    assert_eq!(bodies[1]["input"][1]["type"], "web_search_call");
    assert_eq!(bodies[1]["input"][1]["id"], "ws_1");
}

#[test]
fn invalid_web_search_setting_is_a_clear_error() {
    let fake = Scratch::new("http://127.0.0.1:9/v1");
    let output = fake
        .command()
        .env("MRPIP_WEB_SEARCH", "yes")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains(
        "web_search (MRPIP_WEB_SEARCH or ~/.mrpip/config) must be `local`, `hosted` or `off`"
    ));
}

#[tokio::test]
async fn approve_level_is_shown_logged_and_not_restored_by_resume() {
    use serde_json::{Value, json};
    use std::{io::Write, process::Stdio, sync::atomic::AtomicUsize};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
    let server = MockServer::start().await;
    // Only mittens has bash (#116).
    let brief = json!({"agent":"mittens", "task":"Making a file", "goal":"g", "context":"c", "done":"d", "report":"r"});
    let hand = json!({"type":"function_call", "id":"fc_0", "call_id":"c0", "name":"delegate", "arguments":brief.to_string()});
    let call = json!({"type":"function_call", "id":"fc_1", "call_id":"c1", "name":"bash", "arguments":json!({"command":"echo hi > made.txt"}).to_string()});
    // A note to memory is approved like any edit (#96).
    let note = json!({"type":"function_call", "id":"fc_2", "call_id":"c2", "name":"remember", "arguments":json!({"note":"Tabs, not spaces.", "scope":"project"}).to_string()});
    let text = json!({"type":"message", "id":"msg", "role":"assistant", "content":[{"type":"output_text", "text":"DONE"}]});
    let count = AtomicUsize::new(0);
    Mock::given(method("POST")).respond_with(move |_: &wiremock::Request| {
        let output = match count.fetch_add(1, Ordering::SeqCst) {
            0 => json!([hand, note]),
            1 => json!([call]),
            _ => json!([text]),
        };
        ResponseTemplate::new(200).set_body_json(json!({"id":"resp", "object":"response", "status":"completed", "model":"auto", "output":output, "usage":{"input_tokens":1,"output_tokens":1}}))
    }).mount(&server).await;
    let scratch = Scratch::new(&server.uri());
    let workspace = scratch.0.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let run = |args: &[&str], input: &str| {
        let mut child = scratch
            .command()
            .env("MRPIP_SESSIONS", "on")
            .args(args)
            .current_dir(&workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        String::from_utf8_lossy(&output.stdout).into_owned()
            + &String::from_utf8_lossy(&output.stderr)
    };
    let shown = run(&["--purr"], "run it\n/tools\n");
    assert!(shown.contains("auto-approved (--purr):"), "{shown}");
    assert!(
        shown.contains("bash (mittens only, auto-approved by --purr unless the guard asks)"),
        "{shown}"
    );
    assert!(
        shown.contains("edit_file (mittens only, auto-approved by --purr)"),
        "{shown}"
    );
    assert!(
        shown.contains("web_fetch (auto-approved by --purr)"),
        "{shown}"
    );
    assert!(
        shown.contains("remember (auto-approved by --purr)"),
        "{shown}"
    );
    assert!(shown.contains("NOT a sandbox"), "{shown}");
    assert_eq!(
        fs::read_to_string(workspace.join("made.txt")).unwrap(),
        "hi\n"
    );
    let notes = fs::read_to_string(workspace.join("AGENTS.md")).unwrap();
    assert!(
        notes.starts_with("## Notes\n- ") && notes.ends_with(": Tabs, not spaces.\n"),
        "{notes}"
    );
    let records = || -> Vec<Value> {
        let dir = scratch.0.join(".mrpip/sessions");
        let file = fs::read_dir(dir).unwrap().next().unwrap().unwrap().path();
        let log = fs::read_to_string(file).unwrap();
        log.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    let log = records();
    assert_eq!(log[0]["approve"], "guarded");
    let approvals: Vec<_> = log
        .iter()
        .filter(|line| line["type"] == "approval")
        .collect();
    assert_eq!(approvals.len(), 2);
    for approval in approvals {
        assert_eq!(approval["decision"], "approved");
        assert_eq!(approval["by"], "--purr");
    }

    // Resuming without the flag asks again: the saved mode is not authority.
    let shown = run(&["--resume", "last"], "/tools\n");
    assert!(shown.contains("bash (mittens only, asks first)"), "{shown}");
    assert!(!shown.contains("(auto-approved by --"), "{shown}");
    assert!(!shown.contains("auto-approved (--"), "{shown}");
    let resume = records()
        .into_iter()
        .find(|line| line["type"] == "resume")
        .unwrap();
    assert_eq!(resume["approve"], "ask");

    let shown = run(&["--dangerously-purr", "--resume", "last"], "/tools\n");
    assert!(
        shown.contains("bash (mittens only, auto-approved by --dangerously-purr)"),
        "{shown}"
    );
    assert!(shown.contains("NOTHING is checked"), "{shown}");
}

/// #88: `/model` lists what `GET {base_url}/models` returns, with each
/// protocol's auth, marking the current model; a 404 is a note, and the chat
/// goes on. #111: the same list is checked once at startup, and an unlisted
/// model setting is one warning naming it; without a list, nothing is said.
#[tokio::test]
async fn model_lists_the_providers_models_or_notes_why_not() {
    use serde_json::json;
    use std::{io::Write, process::Stdio};
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, method, path},
    };
    for (api, auth) in [
        ("responses", ("authorization", "Bearer test-key")),
        ("anthropic", ("x-api-key", "test-key")),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .and(header(auth.0, auth.1))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({"data": [{"id": "auto", "object": "model"}, {"id": "other"}]}),
            ))
            // Startup's check, then `/model`.
            .expect(2)
            .mount(&server)
            .await;
        let missing = MockServer::start().await;
        for base in [server.uri(), missing.uri()] {
            let scratch = Scratch::new(&format!("{base}/v1"));
            let output = tokio::task::spawn_blocking(move || {
                let mut child = scratch
                    .command()
                    .env("MRPIP_API", api)
                    .env("MRPIP_MODEL_GARFIELD", "typo-model")
                    .arg("--no-tools")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(b"/model\n/model m2\n")
                    .unwrap();
                child.wait_with_output().unwrap()
            })
            .await
            .unwrap();
            let errors = String::from_utf8_lossy(&output.stderr).into_owned();
            assert!(output.status.success(), "{errors}");
            let expected = if base == server.uri() {
                "model auto\n* auto\n  other\n"
            } else {
                "model auto\ncouldn't list models: model API HTTP 404"
            };
            assert!(errors.contains(expected), "{api}: {errors}");
            assert!(errors.contains("model is now m2"), "{api}: {errors}");
            let warning = "warning: the provider doesn't list typo-model (model.garfield);";
            assert_eq!(
                errors.matches("warning:").count(),
                usize::from(base == server.uri()),
                "{api}: {errors}"
            );
            assert!(
                base != server.uri() || errors.contains(warning),
                "{api}: {errors}"
            );
        }
    }
}

/// #87: the config file is reread between turns when it changes. The mock
/// server edits it during each request: a new `default_model` applies to the next
/// turn, a broken edit warns and keeps the old settings, and an edit that
/// leaves `default_model` alone doesn't undo a `/model` choice.
/// #125: a member added to the config mid-session joins `/crew`, with its
/// file, and the `delegate` tool from the next turn; removing it drops it.
#[tokio::test]
async fn crew_members_from_the_config_join_and_leave_mid_session() {
    use serde_json::{Value, json};
    use std::{
        io::Write,
        os::unix::fs::PermissionsExt,
        process::Stdio,
        sync::atomic::AtomicUsize,
        time::{Duration, SystemTime},
    };
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
    let server = MockServer::start().await;
    let scratch = Scratch::new(&server.uri());
    let config = scratch.0.join(".mrpip/config");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, "").unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    let path = config.clone();
    let requests = AtomicUsize::new(0);
    let felix = "[members.felix]\ndescription = \"Reviews SQL migrations\"\nprompt = \"Look for locks.\"\ntools = \"read-only\"\n";
    Mock::given(method("POST"))
        .respond_with(move |_: &wiremock::Request| {
            let n = requests.fetch_add(1, Ordering::SeqCst);
            if let Some(text) = [felix, ""].get(n) {
                fs::write(&path, text).unwrap();
                let later = SystemTime::now() + Duration::from_secs(n as u64 + 10);
                let file = fs::File::options().write(true).open(&path).unwrap();
                file.set_modified(later).unwrap();
            }
            let text = json!({"type":"message", "id":"msg", "role":"assistant", "content":[{"type":"output_text", "text":"OK"}]});
            ResponseTemplate::new(200).set_body_json(json!({"id":"resp", "object":"response", "status":"completed", "model":"x", "output":[text], "usage":{"input_tokens":1,"output_tokens":1}}))
        })
        .mount(&server)
        .await;
    let output = tokio::task::spawn_blocking(move || {
        let mut child = scratch
            .command()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = b"one\n/crew\ntwo\nthree\n";
        child.stdin.take().unwrap().write_all(input).unwrap();
        (child.wait_with_output().unwrap(), scratch)
    })
    .await
    .unwrap();
    let (output, _scratch) = output;
    let errors = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{errors}");
    for expected in [
        "config: your crew members are now felix",
        "Reviews SQL migrations (~/.mrpip/config)",
        "config: no crew members of your own now",
    ] {
        assert!(errors.contains(expected), "{expected}: {errors}");
    }
    let agents: Vec<Value> = bodies(&server)
        .await
        .iter()
        .map(|body| {
            let tools = body["tools"].as_array().unwrap();
            let delegate = tools
                .iter()
                .find(|tool| tool["name"] == "delegate")
                .unwrap();
            delegate["parameters"]["properties"]["agent"]["enum"].clone()
        })
        .collect();
    let built_in = json!([
        "socks", "mittens", "garfield", "cheshire", "stan", "chester"
    ]);
    let with_felix = json!([
        "socks", "mittens", "garfield", "cheshire", "stan", "chester", "felix"
    ]);
    assert_eq!(agents, [built_in.clone(), with_felix, built_in]);
}

#[tokio::test]
async fn config_edits_apply_between_turns() {
    use serde_json::{Value, json};
    use std::{
        io::Write,
        os::unix::fs::PermissionsExt,
        process::Stdio,
        sync::atomic::AtomicUsize,
        time::{Duration, SystemTime},
    };
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
    let server = MockServer::start().await;
    let scratch = Scratch::new(&server.uri());
    let config = scratch.0.join(".mrpip/config");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, "default_model = 'a'\n").unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    let path = config.clone();
    let requests = AtomicUsize::new(0);
    Mock::given(method("POST"))
        .respond_with(move |_: &wiremock::Request| {
            let n = requests.fetch_add(1, Ordering::SeqCst);
            let edit = ["default_model = 'b'\n", "default_model 'b'\n", "default_model = 'b'\n[prices]\nb = [1, 2]\n"];
            if let Some(text) = edit.get(n) {
                fs::write(&path, text).unwrap();
                // Coarse mtimes could hide a quick edit; move it on explicitly.
                let later = SystemTime::now() + Duration::from_secs(n as u64 + 10);
                fs::File::options()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_modified(later)
                    .unwrap();
            }
            let text = json!({"type":"message", "id":"msg", "role":"assistant", "content":[{"type":"output_text", "text":"OK"}]});
            ResponseTemplate::new(200).set_body_json(json!({"id":"resp", "object":"response", "status":"completed", "model":"x", "output":[text], "usage":{"input_tokens":1,"output_tokens":1}}))
        })
        .mount(&server)
        .await;
    let home = scratch.0.clone();
    let output = tokio::task::spawn_blocking(move || {
        let mut child = scratch
            .command()
            .env_remove("MRPIP_MODEL")
            .env("MRPIP_SESSIONS", "on")
            .arg("--no-tools")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"one\ntwo\nthree\n/model c\nfour\n")
            .unwrap();
        let output = child.wait_with_output().unwrap();
        (output, scratch)
    })
    .await
    .unwrap();
    let (output, _scratch) = output;
    let errors = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{errors}");
    for expected in [
        "config: default_model is now b",
        "config: ~/.mrpip/config line 1: not a valid setting.",
        "config: prices updated",
        "model is now c",
    ] {
        assert!(errors.contains(expected), "{expected}: {errors}");
    }
    let models: Vec<Value> = bodies(&server)
        .await
        .iter()
        .map(|body| body["model"].clone())
        .collect();
    assert_eq!(models, ["a", "b", "b", "c"]);
    assert_eq!(
        fs::read_to_string(config).unwrap(),
        "default_model = 'b'\n[prices]\nb = [1, 2]\n"
    );
    let log = fs::read_dir(home.join(".mrpip/sessions"))
        .unwrap()
        .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect::<String>();
    assert!(
        log.contains(r#"{"applied":{"default_model":"b"},"ts":"#),
        "{log}"
    );
    assert!(log.contains(r#"{"applied":{"prices":true},"ts":"#), "{log}");
}

/// #139: `/savecrew` saves the crew in use (with a `/model` choice) where
/// `/crews` lists it at once; a taken or built-in name is refused; overwrite
/// replaces; a repo save leaves out provider settings and never a key.
#[tokio::test]
async fn savecrew_saves_the_crew_in_use_without_keys() {
    use std::{io::Write, os::unix::fs::PermissionsExt, process::Stdio};
    let scratch = Scratch::new("http://127.0.0.1:9");
    let config = scratch.0.join(".mrpip/config");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(
        &config,
        "base_url = 'http://127.0.0.1:9'\napi_key = 'key-a'\ndefault_model = 'a'\n\n\
         [crews.hard]\nbase_url = 'http://127.0.0.1:8'\napi_key = 'key-b'\ndefault_model = 'big'\n\
         [crews.hard.models]\nsocks = 's'\n",
    )
    .unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    let repo = scratch.0.join("repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    let mut child = scratch
        .command()
        .current_dir(&repo)
        .env_remove("MRPIP_MODEL")
        .env_remove("MRPIP_BASE_URL")
        .env_remove("MRPIP_API_KEY")
        .args(["--no-tools", "--crew", "hard"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"/model bigger\n/savecrew tabby\n/savecrew tabby\n/savecrew socks\n/crews\n/savecrew tabby repo\n/savecrew tabby repo\n/savecrew tabby repo overwrite\n/exit\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");
    let home = fs::read_to_string(&config).unwrap();
    assert!(
        home.ends_with(
            "[crews.tabby]\nbase_url = \"http://127.0.0.1:8\"\ndefault_model = \"bigger\"\nmodels = { socks = \"s\" }\n"
        ),
        "{home}"
    );
    assert!(!home.contains("key-b\"\n"), "{home}");
    assert_eq!(home.matches("[crews.tabby]").count(), 1, "{home}");
    for expected in [
        "saved crew tabby in ~/.mrpip/config:",
        "api_key left out: a saved crew never copies a key",
        "crew tabby already exists; add overwrite",
        "`socks` is taken by Mr. Pip's own crew",
        "  tabby    responses  http://127.0.0.1:8",
        "base_url left out: a repo file can't set it",
        "saved crew tabby in .mrpip/config:",
    ] {
        assert!(errors.contains(expected), "{expected}: {errors}");
    }
    let shared = fs::read_to_string(repo.join(".mrpip/config")).unwrap();
    assert_eq!(
        shared,
        "[crews.tabby]\ndefault_model = \"bigger\"\nmodels = { socks = \"s\" }\n"
    );
}

/// #133: `/crew <name>` moves the chat to a saved crew's provider, key and
/// models mid-session, `/crews` lists every crew's models, and `--resume`
/// comes back on the crew the session last used.
#[tokio::test]
async fn saved_crews_switch_provider_and_models_and_resume_on_them() {
    use serde_json::json;
    use std::{io::Write, os::unix::fs::PermissionsExt, process::Stdio};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
    let reply = || {
        let text = json!({"type":"message", "id":"msg", "role":"assistant", "content":[{"type":"output_text", "text":"OK"}]});
        ResponseTemplate::new(200).set_body_json(json!({"id":"resp", "object":"response", "status":"completed", "model":"x", "output":[text], "usage":{"input_tokens":1,"output_tokens":1}}))
    };
    let (first, second) = (MockServer::start().await, MockServer::start().await);
    for server in [&first, &second] {
        Mock::given(method("POST"))
            .respond_with(reply())
            .mount(server)
            .await;
    }
    let scratch = Scratch::new(&first.uri());
    let config = scratch.0.join(".mrpip/config");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    let text = format!(
        "base_url = '{}'\napi_key = 'key-a'\ndefault_model = 'a'\n\n[crews.hard]\nbase_url = '{}'\napi_key = 'key-b'\ndefault_model = 'big'\n[crews.hard.models]\nsocks = 's'\n",
        first.uri(),
        second.uri()
    );
    fs::write(&config, text).unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    let run = |scratch: Scratch, args: &'static [&'static str], input: &'static [u8]| {
        tokio::task::spawn_blocking(move || {
            let mut child = scratch
                .command()
                .env_remove("MRPIP_MODEL")
                .env_remove("MRPIP_BASE_URL")
                .env_remove("MRPIP_API_KEY")
                .env("MRPIP_SESSIONS", "on")
                .arg("--no-tools")
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(input).unwrap();
            let output = child.wait_with_output().unwrap();
            (
                String::from_utf8_lossy(&output.stderr).into_owned(),
                output.status,
                scratch,
            )
        })
    };
    let (errors, status, scratch) = run(
        scratch,
        &[],
        b"one\n/crews\n/crew nope\n/crew hard\ntwo\n/crew\n/exit\n",
    )
    .await
    .unwrap();
    assert!(status.success(), "{errors}");
    for expected in [
        "* default  responses",
        "  hard     responses",
        // Each member's job beside their model (#148).
        "    socks      s            Explores the codebase\n",
        "    pip        big",
        "no saved crew `nope`",
        "switching to crew hard",
        "crew       hard\n",
    ] {
        assert!(errors.contains(expected), "{expected}: {errors}");
    }
    let (errors, status, _scratch) = run(scratch, &["--resume", "last"], b"three\n")
        .await
        .unwrap();
    assert!(status.success(), "{errors}");
    let first = first.received_requests().await.unwrap();
    let second = second.received_requests().await.unwrap();
    let models = |requests: &[wiremock::Request]| {
        requests
            .iter()
            .filter(|request| request.method == wiremock::http::Method::POST)
            .map(|request| {
                let body: serde_json::Value = request.body_json().unwrap();
                let key = request.headers.get("authorization").unwrap();
                let key = key.to_str().unwrap().to_owned();
                (body["model"].as_str().unwrap().to_owned(), key)
            })
            .collect::<Vec<_>>()
    };
    // The conversation carried over: "two" went out with "one" before it.
    let post = second
        .iter()
        .find(|request| request.method == wiremock::http::Method::POST);
    let input = post.unwrap().body_json::<serde_json::Value>().unwrap()["input"].to_string();
    let (one, two) = (input.find("\"one\""), input.find("\"two\""));
    assert!(one.is_some() && one < two, "{input}");
    let pair = |model: &str, key: &str| (model.to_owned(), format!("Bearer {key}"));
    assert_eq!(models(&first), [pair("a", "key-a")]);
    assert_eq!(
        models(&second),
        [pair("big", "key-b"), pair("big", "key-b")]
    );
}
