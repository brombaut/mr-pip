//! `bash(command)`: run `bash -c` in the workspace after explicit approval.
//! The working directory is NOT a sandbox: an approved command can touch any path
//! or the network. The user must trust the workspace and review each command.
use crate::{
    tools::{Approval, Cancellation, ToolContext, ToolOutcome, ToolRegistry},
    workspace::pin,
};
use rustix::process::{Pid, Signal, kill_process_group};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use std::{
    os::unix::process::ExitStatusExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    task::JoinHandle,
    time::{sleep, timeout},
};

const TIMEOUT: Duration = Duration::from_secs(300);
pub(crate) const STREAM_LIMIT: usize = 32 * 1024;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input {
    /// Shell command, run with `bash -c` in the workspace directory.
    command: String,
}

pub fn register_bash(registry: &mut ToolRegistry, workspace: &Path) -> Result<(), &'static str> {
    // Same symlink-free workspace validation as the file tools; still not a sandbox.
    pin(workspace)?;
    let workspace = workspace.to_owned();
    registry.register::<Input, _, _>(
        "bash",
        "Run a shell command with `bash -c` in the workspace, only after the user approves it. stdin is closed; 300 second timeout; stdout and stderr are each capped at 32768 bytes (truncation is reported). Returns exit_code, signal, stdout and stderr separately; a nonzero exit returns status \"failed\". The user may deny a command.",
        move |input, context| run(workspace.clone(), input.command, context),
    )
}

async fn run(workspace: PathBuf, command: String, context: ToolContext) -> ToolOutcome {
    if command.trim().is_empty() {
        return ToolOutcome::Error {
            message: "command must not be blank".into(),
        };
    }
    let action = format!("bash in {}:\n{command}", workspace.display());
    match context.confirm(action).await {
        Approval::Approved => execute(&workspace, &command, &context.cancellation, TIMEOUT).await,
        Approval::Denied => ToolOutcome::Rejected {
            reason: "the user denied this command; it was not run".into(),
        },
        Approval::Unavailable => ToolOutcome::Rejected {
            reason: "no confirmation available; command not run".into(),
        },
        Approval::Cancelled => ToolOutcome::not_executed(),
    }
}

async fn execute(
    workspace: &Path,
    command: &str,
    cancellation: &Cancellation,
    limit: Duration,
) -> ToolOutcome {
    let spawned = Command::new("bash")
        .arg("-c")
        .arg(command)
        // The key never reaches tool output (and so never verbose logs or the model).
        .env_remove("HEY_BEN_API_KEY")
        .current_dir(workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Own process group, so cleanup reaches every descendant still in it.
        .process_group(0)
        .kill_on_drop(true)
        .spawn();
    let Ok(mut child) = spawned else {
        return ToolOutcome::Error {
            message: "cannot start bash in the workspace".into(),
        };
    };
    let group = child.id().and_then(|id| Pid::from_raw(id as i32));
    let stdout = tokio::spawn(capture(child.stdout.take().expect("stdout is piped")));
    let stderr = tokio::spawn(capture(child.stderr.take().expect("stderr is piped")));
    let ended = tokio::select! {
        status = child.wait() => Ok(status.ok()),
        _ = sleep(limit) => Err(format!("timed out after {} seconds; process group killed", limit.as_secs())),
        _ = cancellation.cancelled() => Err("cancelled; process group killed".into()),
    };
    // Kill the group in every case: on timeout/cancel the whole tree, after a
    // normal exit any background jobs it left behind holding our pipes.
    // ponytail: after a normal exit the leader is already reaped, so an empty
    // group's ID could in theory be reused in that instant; use pidfd if it matters.
    if let Some(group) = group {
        let _ = kill_process_group(group, Signal::KILL);
    }
    let status = match &ended {
        Ok(status) => *status,
        Err(_) => child.wait().await.ok(),
    };
    let (stdout, stdout_truncated) = finish(stdout).await;
    let (stderr, stderr_truncated) = finish(stderr).await;
    let exit_code = status.and_then(|status| status.code());
    let output = json!({
        "exit_code": exit_code,
        "signal": status.and_then(|status| status.signal()),
        "stdout": stdout,
        "stdout_truncated": stdout_truncated,
        "stderr": stderr,
        "stderr_truncated": stderr_truncated,
    });
    match ended {
        Err(reason) => ToolOutcome::Interrupted {
            output,
            reason,
            side_effects_uncertain: true,
        },
        Ok(_) if exit_code == Some(0) => ToolOutcome::Success { output },
        // Includes a missing exit code: never invent success.
        Ok(_) => ToolOutcome::Failed { output },
    }
}

/// Keep reading past the cap so a chatty command never blocks on a full pipe.
pub(crate) async fn capture(mut reader: impl AsyncRead + Unpin) -> (Vec<u8>, bool) {
    let (mut kept, mut truncated, mut buffer) = (Vec::new(), false, [0; 8192]);
    while let Ok(read @ 1..) = reader.read(&mut buffer).await {
        let room = STREAM_LIMIT - kept.len();
        kept.extend_from_slice(&buffer[..read.min(room)]);
        truncated |= read > room;
    }
    (kept, truncated)
}

/// A descendant that escaped the process group (e.g. via setsid) can hold a pipe
/// open forever; stop waiting and report that stream as truncated.
async fn finish(mut task: JoinHandle<(Vec<u8>, bool)>) -> (String, bool) {
    match timeout(Duration::from_secs(2), &mut task).await {
        Ok(Ok((bytes, truncated))) => (String::from_utf8_lossy(&bytes).into_owned(), truncated),
        _ => {
            task.abort();
            (String::new(), true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    async fn exec(command: &str, limit: Duration) -> ToolOutcome {
        execute(Path::new("."), command, &Cancellation::default(), limit).await
    }

    /// Running (not missing or a zombie awaiting its new parent's reap) after 1s.
    fn alive(pid: &str) -> bool {
        let stat = format!("/proc/{}/stat", pid.trim());
        (0..100).all(|_| {
            let running = std::fs::read_to_string(&stat).is_ok_and(|stat| {
                stat.rsplit(')')
                    .next()
                    .is_some_and(|s| !s.starts_with(" Z"))
            });
            if running {
                std::thread::sleep(Duration::from_millis(10));
            }
            running
        })
    }

    #[tokio::test]
    async fn streams_and_status_are_separate_and_nonzero_is_failed() {
        let ToolOutcome::Success { output } = exec("echo out; echo err >&2", TIMEOUT).await else {
            panic!("expected success")
        };
        assert_eq!(output["stdout"], "out\n");
        assert_eq!(output["stderr"], "err\n");
        assert_eq!(output["exit_code"], 0);
        let ToolOutcome::Failed { output } = exec("echo nope >&2; exit 3", TIMEOUT).await else {
            panic!("expected failed")
        };
        assert_eq!(output["exit_code"], 3);
        assert_eq!(output["stderr"], "nope\n");
        let ToolOutcome::Failed { output } = exec("kill -TERM $$", TIMEOUT).await else {
            panic!("expected failed")
        };
        assert_eq!(output["exit_code"], Value::Null);
        assert_eq!(output["signal"], 15);
    }

    #[tokio::test]
    async fn stdin_is_closed_and_output_is_capped_with_truncation_reported() {
        let ToolOutcome::Success { output } = exec("cat; head -c 100000 /dev/zero", TIMEOUT).await
        else {
            panic!("expected success")
        };
        assert_eq!(output["stdout"].as_str().unwrap().len(), STREAM_LIMIT);
        assert_eq!(output["stdout_truncated"], true);
        assert_eq!(output["stderr_truncated"], false);
    }

    #[tokio::test]
    async fn timeout_and_normal_exit_kill_the_process_group_descendants() {
        let start = std::time::Instant::now();
        let ToolOutcome::Interrupted { output, .. } = exec(
            "sleep 1000 & echo $!; sleep 1000",
            Duration::from_millis(300),
        )
        .await
        else {
            panic!("expected interrupted")
        };
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(!alive(output["stdout"].as_str().unwrap()));

        // A background job that outlives its shell must not survive or hang us.
        let ToolOutcome::Success { output } = exec("sleep 1000 & echo $!", TIMEOUT).await else {
            panic!("expected success")
        };
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(!alive(output["stdout"].as_str().unwrap()));
    }

    #[tokio::test]
    async fn cancellation_kills_and_reports_uncertain_effects() {
        let cancellation = Cancellation::default();
        let trigger = cancellation.clone();
        tokio::spawn(async move {
            sleep(Duration::from_millis(200)).await;
            trigger.cancel();
        });
        let outcome = execute(Path::new("."), "sleep 1000", &cancellation, TIMEOUT).await;
        let ToolOutcome::Interrupted {
            side_effects_uncertain,
            reason,
            ..
        } = outcome
        else {
            panic!("expected interrupted")
        };
        assert!(side_effects_uncertain);
        assert!(reason.starts_with("cancelled"));
    }
}
