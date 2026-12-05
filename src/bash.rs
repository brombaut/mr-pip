//! `bash(command)`: run `bash -c` in the workspace after explicit approval.
//! The working directory is NOT a sandbox: an approved command can touch any path
//! or the network. The user must trust the workspace and review each command.
use crate::{
    tools::{Cancellation, ToolContext, ToolOutcome, ToolRegistry},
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

pub(crate) const TIMEOUT: Duration = Duration::from_secs(300);
/// Kept of each of stdout and stderr: this much of the start and of the end.
pub(crate) const HEAD_BYTES: usize = 4 * 1024;
pub(crate) const TAIL_BYTES: usize = 12 * 1024;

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
        include_str!("../prompts/tools/bash.md").trim_end(),
        move |input, context| run(workspace.clone(), input.command, context),
    )
}

async fn run(workspace: PathBuf, command: String, context: ToolContext) -> ToolOutcome {
    if command.trim().is_empty() {
        return ToolOutcome::error("command must not be blank");
    }
    let action = format!("bash in {}:\n{command}", workspace.display());
    match ToolOutcome::unless_approved(context.confirm(action).await, "command") {
        Some(refused) => refused,
        None => execute(&workspace, &command, &context.cancellation, TIMEOUT).await,
    }
}

async fn execute(
    workspace: &Path,
    command: &str,
    cancellation: &Cancellation,
    limit: Duration,
) -> ToolOutcome {
    let mut command_builder = Command::new("bash");
    // The key never reaches tool output (and so never verbose logs or the model).
    for name in crate::config::key_env_vars() {
        command_builder.env_remove(name);
    }
    let spawned = command_builder
        .arg("-c")
        .arg(command)
        .current_dir(workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Own process group, so cleanup reaches every descendant still in it.
        .process_group(0)
        .kill_on_drop(true)
        .spawn();
    let Ok(mut child) = spawned else {
        return ToolOutcome::error("cannot start bash in the workspace");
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

/// The start and the end of a stream (#122): a long test or build run says what
/// failed at the end. Reads past the caps, so a chatty command never blocks on a
/// full pipe.
async fn capture(mut reader: impl AsyncRead + Unpin) -> (Vec<u8>, bool) {
    let (mut head, mut tail) = (Vec::new(), Vec::new());
    let (mut omitted, mut buffer) = (0, [0; 8192]);
    while let Ok(read @ 1..) = reader.read(&mut buffer).await {
        let (first, rest) = buffer[..read].split_at(read.min(HEAD_BYTES - head.len()));
        head.extend_from_slice(first);
        tail.extend_from_slice(rest);
        let extra = tail.len().saturating_sub(TAIL_BYTES);
        tail.drain(..extra);
        omitted += extra;
    }
    if omitted == 0 {
        head.append(&mut tail);
        return (head, false);
    }
    // Cut at line breaks, unless the line is so long that it would cost much.
    const SLACK: usize = 1024;
    if let Some(back) = head.iter().rev().take(SLACK).position(|b| *b == b'\n') {
        head.truncate(head.len() - back);
        omitted += back;
    }
    if let Some(at) = tail.iter().take(SLACK).position(|b| *b == b'\n') {
        tail.drain(..=at);
        omitted += at + 1;
    }
    head.extend_from_slice(format!("\n[... {omitted} bytes omitted ...]\n").as_bytes());
    head.append(&mut tail);
    (head, true)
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
        let omitted = 100_000 - HEAD_BYTES - TAIL_BYTES;
        assert_eq!(
            output["stdout"].as_str().unwrap().replace('\0', ""),
            format!("\n[... {omitted} bytes omitted ...]\n")
        );
        assert_eq!(output["stdout_truncated"], true);
        assert_eq!(output["stderr_truncated"], false);
    }

    #[tokio::test]
    async fn long_output_keeps_whole_lines_from_the_start_and_the_end() {
        let all: String = (1..=20_000).map(|n| format!("{n}\n")).collect();
        let (kept, truncated) = capture(all.as_bytes()).await;
        let kept = String::from_utf8(kept).unwrap();
        assert!(truncated && kept.len() <= HEAD_BYTES + TAIL_BYTES + 64);
        let (head, rest) = kept.split_once("\n[... ").unwrap();
        let (omitted, tail) = rest.split_once(" bytes omitted ...]\n").unwrap();
        assert!(all.starts_with(head) && head.ends_with('\n'));
        assert!(all.ends_with(&format!("\n{tail}")) && tail.ends_with("\n20000\n"));
        let omitted: usize = omitted.parse().unwrap();
        assert_eq!(head.len() + omitted + tail.len(), all.len());
        // Exactly at the cap nothing is cut.
        let fits = &all.as_bytes()[..HEAD_BYTES + TAIL_BYTES];
        assert_eq!(capture(fits).await, (fits.to_vec(), false));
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
