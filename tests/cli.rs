use std::process::Command;

fn command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mrpip"));
    command
        .env("MRPIP_API", "anthropic")
        .env("MRPIP_BASE_URL", "http://127.0.0.1:9/v1")
        .env("MRPIP_API_KEY", "offline-test-key")
        .env("MRPIP_MODEL", "test-model")
        .env_remove("MRPIP_MAX_TOKENS")
        .env("MRPIP_SESSIONS", "off")
        .env("HOME", "/nonexistent-mrpip-home");
    command
}

#[test]
fn invalid_output_budget_fails_before_credentials() {
    for value in [
        "",
        "0",
        "-1",
        "4294967296",
        "8192 ",
        "private-invalid-budget",
    ] {
        let output = command()
            .env_remove("MRPIP_API_KEY")
            .env("MRPIP_MAX_TOKENS", value)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("MRPIP_MAX_TOKENS"));
        assert!(!error.contains("private-invalid-budget"));
        assert!(!error.contains("MRPIP_API_KEY"));
    }
}

#[cfg(unix)]
#[test]
fn non_unicode_output_budget_is_rejected_without_printing_it() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let output = command()
        .env("MRPIP_MAX_TOKENS", OsString::from_vec(vec![0xff]))
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("MRPIP_MAX_TOKENS"));
}

#[test]
fn valid_output_budget_reaches_anthropic_chat_without_an_api_call() {
    let output = command().env("MRPIP_MAX_TOKENS", "8192").output().unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    assert_eq!(output.stdout, b"You: \n");
}

#[test]
fn sessions_setting_is_validated_and_resume_needs_it_on() {
    let output = command().env("MRPIP_SESSIONS", "maybe").output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("must be `on` or `off`"));
    let output = command().args(["--resume", "last"]).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("sessions on"));
    let output = command().arg("--resume").output().unwrap();
    assert!(String::from_utf8_lossy(&output.stderr).contains("--resume requires"));
}

#[test]
fn each_missing_setting_fails_with_actionable_message() {
    for name in ["MRPIP_BASE_URL", "MRPIP_API_KEY", "MRPIP_MODEL"] {
        let output = command().env_remove(name).output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains(&format!("set {name}")));
    }
}

#[test]
fn responses_api_is_the_default_and_anthropic_is_text_only() {
    for api in ["responses", ""] {
        let output = command().env("MRPIP_API", api).output().unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"You: \n");
    }
    let output = command().env_remove("MRPIP_API").output().unwrap();
    assert!(output.status.success());
    // An approval level has nothing to approve there, and is not an error.
    let output = command().args(["--purr"]).output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"You: \n");
}

#[test]
fn invalid_base_url_fails_without_printing_it() {
    let output = command()
        .env("MRPIP_BASE_URL", "http://user:private-secret@localhost/v1")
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
        let output = command().env("MRPIP_API_KEY", key).output().unwrap();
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
    let output = command().env("MRPIP_MODEL", "two words").output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("default_model (MRPIP_MODEL or ~/.mrpip/config)"));
    assert!(!error.contains("two words"));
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

#[cfg(unix)]
mod config_file {
    use super::command;
    use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

    /// A throwaway `$HOME` holding `.mrpip/config` with the given text and mode.
    struct Home(PathBuf);
    impl Home {
        fn new(name: &str, text: &str, mode: u32) -> Self {
            let home =
                std::env::temp_dir().join(format!("mrpip-home-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&home);
            fs::create_dir_all(home.join(".mrpip")).unwrap();
            let config = home.join(".mrpip/config");
            fs::write(&config, text).unwrap();
            fs::set_permissions(&config, fs::Permissions::from_mode(mode)).unwrap();
            Self(home)
        }
    }
    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const FILE: &str = "# offline test\nbase_url = \"http://127.0.0.1:9/v1\"\napi_key = \"file-secret-key\"\ndefault_model = \"file-model\"\n";

    fn without_env(home: &Home) -> std::process::Command {
        let mut command = command();
        for name in [
            "MRPIP_API",
            "MRPIP_BASE_URL",
            "MRPIP_API_KEY",
            "MRPIP_MODEL",
        ] {
            command.env_remove(name);
        }
        // In `$HOME`, so the checkout's own `.mrpip/config` is never read (#137).
        command.env("HOME", &home.0).current_dir(&home.0);
        command
    }

    /// #137: a repo's `.mrpip/config` overrides the home one; a bad one, or
    /// one that sets the provider, is left out with a warning.
    #[test]
    fn a_repo_config_layers_over_home_and_a_bad_one_is_left_out() {
        let home = Home::new("repo", FILE, 0o600);
        let repo = home.0.join("project");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(repo.join("src/.mrpip")).unwrap();
        fs::create_dir_all(repo.join(".mrpip")).unwrap();
        let run = |text: &str| {
            fs::write(repo.join(".mrpip/config"), text).unwrap();
            let output = without_env(&home)
                .current_dir(repo.join("src"))
                .arg("--no-tools")
                .stdin(std::process::Stdio::piped())
                .output()
                .unwrap();
            let errors = String::from_utf8_lossy(&output.stderr).into_owned();
            (output.status.success(), errors)
        };
        // Found from a subdirectory, at the git root: the repo's (bad) model
        // wins over the home one.
        let (ok, errors) = run("default_model = 'two words'\n");
        assert!(
            !ok && errors.contains("default_model (MRPIP_MODEL"),
            "{errors}"
        );
        for (text, warning) in [
            (
                "default_model 'x'\n",
                "config: .mrpip/config line 1: not a valid setting.",
            ),
            (
                "base_url = 'https://elsewhere'\n",
                "config: .mrpip/config line 1: api, base_url, api_key and api_key_env are read only from ~/.mrpip/config",
            ),
        ] {
            let (ok, errors) = run(text);
            assert!(ok && errors.contains(warning), "{text}: {errors}");
            assert!(errors.contains("leaving .mrpip/config out"), "{errors}");
        }
    }

    #[test]
    fn file_alone_reaches_chat_and_env_overrides_it() {
        let home = Home::new("alone", FILE, 0o600);
        let output = without_env(&home).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"You: \n");
        // An invalid env value wins over a valid file value...
        let output = without_env(&home)
            .env("MRPIP_MODEL", "two words")
            .output()
            .unwrap();
        assert!(!output.status.success());
        // ...and a valid env value wins over an invalid file value.
        let home = Home::new("override", &FILE.replace("file-model", "two words"), 0o600);
        let output = without_env(&home)
            .env("MRPIP_MODEL", "env-model")
            .output()
            .unwrap();
        assert!(output.status.success());
    }

    #[test]
    fn readable_by_others_is_refused_without_printing_the_key() {
        for mode in [0o640, 0o604, 0o620] {
            let home = Home::new(&format!("mode{mode:o}"), FILE, mode);
            let output = without_env(&home).output().unwrap();
            assert!(!output.status.success());
            assert!(output.stdout.is_empty());
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(error.contains("chmod 600 ~/.mrpip/config"), "{error}");
            assert!(!error.contains("file-secret-key"));
        }
    }

    #[test]
    fn bad_lines_and_missing_settings_point_at_the_file() {
        let home = Home::new("syntax", "default_model = 'm'\nsk-file-secret\n", 0o600);
        let error =
            String::from_utf8_lossy(&without_env(&home).output().unwrap().stderr).into_owned();
        assert!(error.contains("~/.mrpip/config line 2"), "{error}");
        assert!(!error.contains("sk-file-secret"));
        let home = Home::new("missing", "default_model = 'm'\n", 0o600);
        let error =
            String::from_utf8_lossy(&without_env(&home).output().unwrap().stderr).into_owned();
        assert!(
            error.contains("set MRPIP_BASE_URL or `base_url` in ~/.mrpip/config"),
            "{error}"
        );
    }
}
