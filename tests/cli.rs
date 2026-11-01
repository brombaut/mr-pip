use std::process::Command;

fn command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hey-ben"));
    command
        .env("HEY_BEN_API", "anthropic")
        .env("HEY_BEN_BASE_URL", "http://127.0.0.1:9/v1")
        .env("HEY_BEN_API_KEY", "offline-test-key")
        .env("HEY_BEN_MODEL", "test-model")
        .env_remove("HEY_BEN_MAX_TOKENS");
    command
}

#[test]
fn invalid_output_budget_fails_before_credentials_or_discovery_in_both_modes() {
    for flags in [vec![], vec!["--opencode"]] {
        for value in [
            "",
            "0",
            "-1",
            "4294967296",
            "8192 ",
            "private-invalid-budget",
        ] {
            let output = command()
                .args(&flags)
                .env_remove("HEY_BEN_API_KEY")
                .env("PATH", "")
                .env("HEY_BEN_MAX_TOKENS", value)
                .output()
                .unwrap();
            assert!(!output.status.success());
            assert!(output.stdout.is_empty());
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(error.contains("HEY_BEN_MAX_TOKENS"));
            assert!(!error.contains("private-invalid-budget"));
            assert!(!error.contains("HEY_BEN_API_KEY"));
            assert!(!error.contains("cannot run opencode"));
        }
    }
}

#[cfg(unix)]
#[test]
fn non_unicode_output_budget_is_rejected_without_printing_it() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let output = command()
        .env("HEY_BEN_MAX_TOKENS", OsString::from_vec(vec![0xff]))
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("HEY_BEN_MAX_TOKENS"));
}

#[test]
fn valid_output_budget_reaches_anthropic_chat_without_an_api_call() {
    let output = command()
        .env("HEY_BEN_MAX_TOKENS", "8192")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    assert_eq!(output.stdout, b"You: \n");
}

#[test]
fn each_missing_setting_fails_with_actionable_message() {
    for name in [
        "HEY_BEN_API",
        "HEY_BEN_BASE_URL",
        "HEY_BEN_API_KEY",
        "HEY_BEN_MODEL",
    ] {
        let output = command().env_remove(name).output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains(&format!("set {name}")));
    }
}

#[test]
fn responses_api_reaches_chat_and_anthropic_rejects_tools() {
    let output = command().env("HEY_BEN_API", "responses").output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"You: \n");
    let output = command().arg("--tools").output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("HEY_BEN_API=responses"));
}

#[test]
fn invalid_base_url_fails_without_printing_it() {
    let output = command()
        .env(
            "HEY_BEN_BASE_URL",
            "http://user:private-secret@localhost/v1",
        )
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("base URL"));
    assert!(!error.contains("private-secret"));
}

#[test]
fn blank_or_invalid_key_fails_without_printing_the_key() {
    for key in [" \t", "secret\ninvalid-header"] {
        let output = command().env("HEY_BEN_API_KEY", key).output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(diagnostic.starts_with("error:"));
        assert!(!diagnostic.contains(key));
    }
}

#[test]
fn eof_exits_without_making_an_api_call() {
    let output = command().output().unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let message = String::from_utf8_lossy(&output.stdout);
    assert_eq!(message, "You: \n");
    assert!(!message.contains("offline-test-key"));
}

#[test]
fn blank_lines_are_skipped_without_an_api_call() {
    use std::{io::Write, process::Stdio};
    let mut child = command()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"\n \t\r\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "You: You: You: \n");
}

#[test]
fn invalid_model_fails_before_chat_starts() {
    let output = command()
        .env("HEY_BEN_MODEL", "two words")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("HEY_BEN_MODEL"));
}

#[cfg(unix)]
#[test]
fn ctrl_c_exits_while_stdin_is_still_open() {
    use std::{
        io::Read,
        process::{Child, Stdio},
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    // Reap the process even if a regression causes a timeout or an assertion fails.
    struct Process(Child);
    impl Drop for Process {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let mut process = Process(
        command()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut stdout = process.0.stdout.take().unwrap();
    let (ready, observed) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut prompt = [0; 5];
        ready
            .send(stdout.read_exact(&mut prompt).map(|()| prompt))
            .unwrap();
        stdout
    });
    assert_eq!(
        observed
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap(),
        *b"You: "
    );
    let _stdout = reader.join().unwrap();
    assert!(
        Command::new("kill")
            .args(["-s", "INT", &process.0.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = process.0.try_wait().unwrap() {
            assert!(status.success(), "unexpected signal exit: {status}");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Ctrl-C did not exit with stdin open"
        );
        thread::sleep(Duration::from_millis(10));
    }
}
