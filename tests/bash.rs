//! Real bash tool + real terminal approval prompt, against a mock Responses server.
use mr_pip::{
    agent::Agent,
    bash::register_bash,
    chat::Approvals,
    line_editor::{Input, Key},
    render::Style,
    responses::ResponsesClient,
    terminal::{ChatOptions, run_chat_with_prompts},
    tools::{Cancellation, ToolContext, ToolRegistry},
};
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

fn workspace(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mrpip-bash-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn reply(output: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"id":"resp", "object":"response",
        "status":"completed", "model":"test", "output":[output],
        "usage":{"input_tokens":1,"output_tokens":1}}))
}

/// One bash call, then a final text reply.
async fn server(command: &str) -> MockServer {
    let server = MockServer::start().await;
    let replies = [
        reply(
            json!({"type":"function_call", "id":"fc_1", "call_id":"call_1", "name":"bash",
            "arguments":json!({"command":command}).to_string(), "status":"completed"}),
        ),
        reply(
            json!({"type":"message", "id":"msg", "status":"completed", "role":"assistant",
            "content":[{"type":"output_text", "text":"done", "annotations":[]}]}),
        ),
    ];
    let index = AtomicUsize::new(0);
    Mock::given(method("POST"))
        .respond_with(move |_: &wiremock::Request| {
            replies[index.fetch_add(1, Ordering::SeqCst).min(1)].clone()
        })
        .mount(&server)
        .await;
    server
}

async fn bash_outcome(server: &MockServer) -> Option<Value> {
    let requests = server.received_requests().await.unwrap();
    let body: Value = requests.get(1)?.body_json().unwrap();
    let item = body["input"]
        .as_array()?
        .iter()
        .find(|item| item["type"] == "function_call_output")?;
    serde_json::from_str(item["output"].as_str()?).ok()
}

#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);
impl Write for Shared {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Shared {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
    async fn wait_for(&self, needle: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.text().contains(needle) {
            assert!(
                Instant::now() < deadline,
                "never saw {needle:?}: {}",
                self.text()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

enum Answer {
    Line(&'static str),
    /// Approve with keys, then press Esc once the command has started.
    YesThenEsc,
    Eof,
    CtrlC,
    /// `--purr` or `--dangerously-purr` (the `approve` setting's value):
    /// nobody answers; wait for the command's result.
    Auto(&'static str),
    /// `--purr`, and the guard asks: answer with this line.
    Guarded(&'static str),
    /// `--dangerously-purr`, and its floor asks (#113): answer with this line.
    Floor(&'static str),
}

/// Each line as whole-line input, or (`tty`) as keystrokes ending in Enter.
async fn send(lines: &mpsc::Sender<io::Result<Input>>, text: &str, tty: bool) {
    if !tty {
        return lines.send(Ok(text.into())).await.unwrap();
    }
    for c in text.chars() {
        lines.send(Ok(Input::Key(Key::Char(c)))).await.unwrap();
    }
    lines.send(Ok(Input::Key(Key::Enter))).await.unwrap();
}

/// Queue `typed_ahead` with the chat line, then answer only after the prompt shows.
async fn session(
    workspace: &Path,
    command: &str,
    typed_ahead: &[&str],
    answer: Answer,
) -> (MockServer, String) {
    session_in(workspace, command, typed_ahead, answer, false).await
}

async fn session_in(
    workspace: &Path,
    command: &str,
    typed_ahead: &[&str],
    answer: Answer,
    tty: bool,
) -> (MockServer, String) {
    let server = server(command).await;
    let (confirmation, mut prompts) = Approvals::new();
    let mut registry = ToolRegistry::default();
    register_bash(&mut registry, workspace).unwrap();
    let context = ToolContext {
        workspace: workspace.into(),
        confirmation: Some(Arc::new(confirmation)),
        cancellation: Cancellation::default(),
    };
    let client = ResponsesClient::new("fake-key", &server.uri()).unwrap();
    let mut agent = Agent::with_tools(client, "test", 256, registry, context).unwrap();
    let (lines, mut input) = mpsc::channel(256);
    send(&lines, "please run it", tty).await;
    for line in typed_ahead {
        send(&lines, line, tty).await;
    }
    let (ctrl_c, shutdown) = oneshot::channel::<()>();
    let (errors, mut output) = (Shared::default(), Vec::new());
    let (watched, mut writer) = (errors.clone(), errors.clone());
    let workspace_path = workspace.to_path_buf();
    let mut options = ChatOptions {
        style: Style {
            tty,
            ..Style::default()
        },
        detail: true,
        settings: json!({"approve": match answer {
            Answer::Auto(level) => level,
            Answer::Guarded(_) => "guarded",
            Answer::Floor(_) => "all",
            _ => "ask",
        }}),
        ..Default::default()
    };
    let chat = run_chat_with_prompts(
        &mut agent,
        &mut input,
        &mut prompts,
        &mut output,
        &mut writer,
        async {
            // A dropped sender is not Ctrl-C.
            if shutdown.await.is_err() {
                std::future::pending::<()>().await;
            }
        },
        &mut options,
    );
    let driver = async move {
        if matches!(answer, Answer::Auto(_)) {
            watched.wait_for("result: ").await;
            return drop(lines);
        }
        watched.wait_for("request above? [y/N] ").await;
        match answer {
            Answer::Auto(_) => unreachable!(),
            Answer::Line(line) | Answer::Guarded(line) | Answer::Floor(line) => {
                send(&lines, line, tty).await;
                drop(lines);
            }
            Answer::YesThenEsc => {
                send(&lines, "y", tty).await;
                let started = workspace_path.join("started");
                while !started.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                lines.send(Ok(Input::Key(Key::Esc))).await.unwrap();
                watched.wait_for("cancelled;").await;
                drop(lines);
            }
            Answer::Eof => drop(lines),
            Answer::CtrlC => {
                ctrl_c.send(()).unwrap();
                drop(lines);
            }
        }
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(chat, driver)
    })
    .await
    .expect("chat finished");
    result.unwrap();
    (server, errors.text())
}

#[tokio::test]
async fn approved_command_runs_in_workspace_and_reports_streams() {
    let dir = workspace("approve");
    let (server, errors) = session(
        &dir,
        "pwd; echo made > made.txt; echo warn >&2",
        &[],
        Answer::Line("y"),
    )
    .await;
    assert!(errors.contains(&format!(
        "confirm:\n  | bash in {}:\n  | pwd; echo made",
        dir.display()
    )));
    assert!(errors.contains("result: ok (exit_code=0)"));
    assert_eq!(
        std::fs::read_to_string(dir.join("made.txt")).unwrap(),
        "made\n"
    );
    let outcome = bash_outcome(&server).await.unwrap();
    assert_eq!(outcome["status"], "success");
    assert_eq!(outcome["output"]["stdout"], format!("{}\n", dir.display()));
    assert_eq!(outcome["output"]["stderr"], "warn\n");
}

#[tokio::test]
async fn approve_guarded_and_all_show_the_command_and_run_it_without_asking() {
    for (level, flag) in [("guarded", "--purr"), ("all", "--dangerously-purr")] {
        let dir = workspace(level);
        // Type-ahead is not an answer and is not discarded: it becomes the next message.
        let (server, errors) =
            session(&dir, "echo made > made.txt", &["n"], Answer::Auto(level)).await;
        assert!(errors.contains(&format!(
            "auto-approved ({flag}):\n  | bash in {}:\n  | echo made > made.txt\n",
            dir.display()
        )));
        assert!(!errors.contains("[y/N]"), "{errors}");
        assert!(!errors.contains("discarded"), "{errors}");
        assert_eq!(
            std::fs::read_to_string(dir.join("made.txt")).unwrap(),
            "made\n"
        );
        assert_eq!(bash_outcome(&server).await.unwrap()["status"], "success");
    }
}

#[tokio::test]
async fn auto_approval_uses_the_tool_gutter_on_a_terminal() {
    let dir = workspace("auto-gutter");
    let (_, errors) = session_in(&dir, "echo made", &[], Answer::Auto("guarded"), true).await;
    assert!(
        errors.contains(&format!(
            "  ⎿ auto-approved (--purr):\n    | bash in {}:\n    | echo made\n    result: ok",
            dir.display()
        )),
        "{errors:?}"
    );
    assert!(!errors.contains("tool: bash"), "{errors:?}");
    assert!(!errors.contains("[y/N]"), "{errors:?}");
}

// The flagged commands only delete a directory made inside the test's own
// scratch workspace, named by a relative path.
#[tokio::test]
async fn guard_asks_with_the_reason_and_a_denial_runs_nothing() {
    let dir = workspace("guard-deny");
    std::fs::create_dir(dir.join("victim")).unwrap();
    let (server, errors) = session(&dir, "rm -rf victim", &[], Answer::Guarded("n")).await;
    assert!(
        errors.contains("--purr asks first: recursive delete (`rm -r`)\nconfirm:\n"),
        "{errors}"
    );
    assert!(!errors.contains("auto-approved"), "{errors}");
    assert!(dir.join("victim").exists());
    assert_eq!(bash_outcome(&server).await.unwrap()["status"], "rejected");

    let dir = workspace("guard-approve");
    std::fs::create_dir(dir.join("victim")).unwrap();
    let (server, _) = session(&dir, "rm -rf victim", &[], Answer::Guarded("y")).await;
    assert!(!dir.join("victim").exists());
    assert_eq!(bash_outcome(&server).await.unwrap()["status"], "success");
}

#[tokio::test]
async fn approve_all_runs_what_the_guard_would_flag() {
    let dir = workspace("dangerous-flagged");
    std::fs::create_dir(dir.join("victim")).unwrap();
    let (server, errors) = session(&dir, "rm -rf victim", &[], Answer::Auto("all")).await;
    assert!(
        errors.contains("auto-approved (--dangerously-purr):"),
        "{errors}"
    );
    assert!(!errors.contains("[y/N]"), "{errors}");
    assert!(!dir.join("victim").exists());
    assert_eq!(bash_outcome(&server).await.unwrap()["status"], "success");
}

/// #113: a command on the floor asks even under --dangerously-purr. Denied,
/// so it never runs (there is no repository or remote here anyway).
#[tokio::test]
async fn approve_all_still_asks_about_a_catastrophic_command() {
    let dir = workspace("dangerous-floor");
    let command = "sudo git push --force origin main";
    let (server, errors) = session(&dir, command, &[], Answer::Floor("n")).await;
    assert!(
        errors.contains(
            "--dangerously-purr asks first: force push overwrites remote history\nconfirm:\n"
        ),
        "{errors}"
    );
    assert!(!errors.contains("auto-approved"), "{errors}");
    assert_eq!(bash_outcome(&server).await.unwrap()["status"], "rejected");
}

#[tokio::test]
async fn nonzero_exit_is_a_failed_outcome_with_streams() {
    let dir = workspace("fail");
    let (server, errors) = session(&dir, "echo why >&2; exit 4", &[], Answer::Line("yes")).await;
    assert!(errors.contains("result: failed (exit_code=4)"));
    let outcome = bash_outcome(&server).await.unwrap();
    assert_eq!(outcome["status"], "failed");
    assert_eq!(outcome["output"]["stderr"], "why\n");
}

#[tokio::test]
async fn anything_but_yes_denies_and_nothing_runs() {
    for answer in ["n", "", "yy", "sure"] {
        let dir = workspace("deny");
        let (server, errors) = session(&dir, "touch ran", &[], Answer::Line(answer)).await;
        assert!(errors.contains("not approved"), "{answer:?}");
        assert!(!dir.join("ran").exists(), "{answer:?}");
        assert_eq!(bash_outcome(&server).await.unwrap()["status"], "rejected");
    }
}

#[tokio::test]
async fn type_ahead_cannot_approve_and_eof_is_unavailable() {
    let dir = workspace("typeahead");
    let (server, errors) = session(&dir, "touch ran", &["y", "yes"], Answer::Eof).await;
    assert!(errors.contains("(discarded 2 line(s) typed before this prompt)"));
    assert!(!dir.join("ran").exists());
    let outcome = bash_outcome(&server).await.unwrap();
    assert_eq!(outcome["status"], "rejected");
    assert!(
        outcome["reason"]
            .as_str()
            .unwrap()
            .contains("no confirmation available")
    );
}

#[tokio::test]
async fn keystroke_input_approves_only_keys_typed_after_the_prompt() {
    // Keys typed mid-turn go to the next message, never to the prompt.
    let dir = workspace("keys-typeahead");
    let (server, errors) = session_in(&dir, "touch ran", &["y"], Answer::Eof, true).await;
    assert!(errors.contains("not approved"));
    assert!(!dir.join("ran").exists());
    assert_eq!(bash_outcome(&server).await.unwrap()["status"], "rejected");
    // Typed after it, `y` + Enter approves (and is echoed on the prompt line).
    let dir = workspace("keys-approve");
    let (_, errors) = session_in(&dir, "touch ran", &[], Answer::Line("y"), true).await;
    assert!(errors.contains("[y/N] y\x1b[K\n"), "{errors:?}");
    // One header per action (#94): the approval block replaces the tool line.
    assert!(
        errors.contains("Approval needed · bash\n  | bash in "),
        "{errors:?}"
    );
    assert!(!errors.contains("tool: bash"), "{errors:?}");
    assert!(!errors.contains("confirm:"), "{errors:?}");
    assert!(dir.join("ran").exists());
    let dir = workspace("keys-deny");
    session_in(&dir, "touch ran", &[], Answer::Line("yy"), true).await;
    assert!(!dir.join("ran").exists());
}

#[tokio::test]
async fn esc_after_an_approved_command_started_keeps_the_turn_and_sends_nothing_more() {
    let dir = workspace("esc-keep");
    let (server, errors) = session_in(
        &dir,
        "touch started; sleep 30",
        &[],
        Answer::YesThenEsc,
        true,
    )
    .await;
    assert!(
        errors.contains("cancelled; Mr. Pip remembers what you asked and what was done"),
        "{errors:?}"
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn ctrl_c_at_the_prompt_runs_nothing_and_sends_nothing_more() {
    let dir = workspace("ctrlc-prompt");
    let (server, _) = session(&dir, "touch ran", &[], Answer::CtrlC).await;
    assert!(!dir.join("ran").exists());
    // Interrupted before another inference request: only the first was sent.
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

/// The actual binary: Ctrl-C while an approved command and a descendant run,
/// with stdin still open, exits within 5 seconds and leaves neither alive.
#[tokio::test]
async fn binary_ctrl_c_during_command_kills_shell_and_descendants() {
    use std::{
        io::{BufRead, BufReader},
        process::{Command, Stdio},
    };
    let dir = workspace("ctrlc-binary");
    let server = server("sleep 1000 & echo $! > child.pid; echo $$ > shell.pid; sleep 1000").await;
    // In the binary only mittens has bash (#116), so the first reply delegates.
    let brief = json!({"agent":"mittens", "goal":"g", "context":"c", "done":"d", "report":"r"});
    Mock::given(method("POST"))
        .respond_with(reply(
            json!({"type":"function_call", "id":"fc_0", "call_id":"call_0", "name":"delegate",
            "arguments":brief.to_string(), "status":"completed"}),
        ))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrpip"))
        .current_dir(&dir)
        .env("MRPIP_API", "responses")
        .env("HOME", &dir)
        .env("MRPIP_BASE_URL", server.uri())
        .env("MRPIP_API_KEY", "fake-key")
        .env("MRPIP_MODEL", "test")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let stderr = BufReader::new(child.stderr.take().unwrap());
    let (seen, prompt) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in stderr.lines().map_while(Result::ok) {
            let _ = seen.send(line);
        }
    });
    writeln!(stdin, "please run it").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    // The prompt line has no newline; the command echo line precedes it.
    while !prompt
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .starts_with("  | sleep 1000 &")
    {}
    tokio::time::sleep(Duration::from_millis(100)).await;
    writeln!(stdin, "y").unwrap();
    let pid = |name: &str| loop {
        if let Ok(pid) = std::fs::read_to_string(dir.join(name))
            && !pid.trim().is_empty()
        {
            break pid.trim().to_owned();
        }
        assert!(Instant::now() < deadline, "command never started");
        std::thread::sleep(Duration::from_millis(10));
    };
    let (shell, descendant) = (pid("shell.pid"), pid("child.pid"));
    assert!(
        Command::new("kill")
            .args(["-s", "INT", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > Duration::from_secs(5) {
            let _ = child.kill();
            panic!("Ctrl-C did not exit within 5 seconds");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(status.success(), "{status}");
    for pid in [shell, descendant] {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        assert!(
            stat.is_empty() || stat.rsplit(')').next().unwrap().starts_with(" Z"),
            "{pid} alive"
        );
    }
    drop(stdin);
}
