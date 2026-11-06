use crate::error::{error, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;

pub const DEFAULT_PROCESS_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_PROCESS_OUTPUT_LIMIT: usize = 1024 * 1024;
#[cfg(windows)]
const WINDOWS_CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessOutput {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
}

/// Runs a program directly, without a shell, and drains both output pipes while
/// enforcing a total time limit and independent output limits.
pub async fn run_process(
    program: &str,
    args: &[String],
    cwd: Option<&Path>,
    timeout: Duration,
    cancellation: CancellationToken,
) -> Result<ProcessOutput> {
    run_process_bounded(
        program,
        args,
        cwd,
        timeout,
        cancellation,
        DEFAULT_PROCESS_OUTPUT_LIMIT,
    )
    .await
}

pub async fn run_process_bounded(
    program: &str,
    args: &[String],
    cwd: Option<&Path>,
    timeout: Duration,
    cancellation: CancellationToken,
    output_limit: usize,
) -> Result<ProcessOutput> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    hide_console_window(&mut command);

    let mut child = command
        .spawn()
        .map_err(|e| error(format!("failed to start {program}: {e}")))?;
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();

    let mut status = None;
    let mut stdout_bytes = Vec::new();
    let mut stderr_bytes = Vec::new();
    let mut stdout_truncated = false;
    let mut stderr_truncated = false;
    let mut stdout_buffer = [0_u8; 8192];
    let mut stderr_buffer = [0_u8; 8192];
    let mut deadline = Box::pin(tokio::time::sleep(timeout));

    loop {
        if status.is_some() && stdout.is_none() && stderr.is_none() {
            break;
        }

        tokio::select! {
            biased;
            _ = cancellation.cancelled() => {
                stop_child(&mut child).await?;
                return Err(error("process cancelled"));
            }
            _ = &mut deadline => {
                stop_child(&mut child).await?;
                return Err(error(format!(
                    "process timed out after {} ms",
                    timeout.as_millis()
                )));
            }
            result = child.wait(), if status.is_none() => {
                status = Some(result?);
            }
            result = async {
                stdout.as_mut().expect("checked by select guard").read(&mut stdout_buffer).await
            }, if stdout.is_some() => {
                let read = result?;
                if read == 0 {
                    stdout = None;
                } else {
                    append_bounded(
                        &mut stdout_bytes,
                        &mut stdout_truncated,
                        &stdout_buffer[..read],
                        output_limit,
                    );
                }
            }
            result = async {
                stderr.as_mut().expect("checked by select guard").read(&mut stderr_buffer).await
            }, if stderr.is_some() => {
                let read = result?;
                if read == 0 {
                    stderr = None;
                } else {
                    append_bounded(
                        &mut stderr_bytes,
                        &mut stderr_truncated,
                        &stderr_buffer[..read],
                        output_limit,
                    );
                }
            }
        }
    }

    let status = status.ok_or_else(|| error("process ended without an exit status"))?;
    Ok(ProcessOutput {
        success: status.success(),
        exit_code: status.code(),
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
        stdout_truncated,
        stderr_truncated,
    })
}

/// Executes a shell command for local tools, using a no-op cancellation token
/// when the caller does not need cancellation.
pub async fn execute(
    command: &str,
    cwd: &Path,
    timeout: Duration,
    cancellation: Option<CancellationToken>,
) -> Result<ProcessOutput> {
    run_shell(
        command,
        Some(cwd),
        timeout,
        cancellation.unwrap_or_default(),
    )
    .await
}

/// Executes a command using the platform shell (`cmd /C` or `sh -c`).
pub async fn run_shell(
    command: &str,
    cwd: Option<&Path>,
    timeout: Duration,
    cancellation: CancellationToken,
) -> Result<ProcessOutput> {
    run_shell_bounded(
        command,
        cwd,
        timeout,
        cancellation,
        DEFAULT_PROCESS_OUTPUT_LIMIT,
    )
    .await
}

pub async fn run_shell_bounded(
    command: &str,
    cwd: Option<&Path>,
    timeout: Duration,
    cancellation: CancellationToken,
    output_limit: usize,
) -> Result<ProcessOutput> {
    #[cfg(windows)]
    let (program, args) = ("cmd", vec!["/C".to_owned(), command.to_owned()]);
    #[cfg(not(windows))]
    let (program, args) = ("sh", vec!["-c".to_owned(), command.to_owned()]);

    run_process_bounded(program, &args, cwd, timeout, cancellation, output_limit).await
}

async fn stop_child(child: &mut Child) -> Result<()> {
    if let Err(e) = child.start_kill() {
        if e.kind() != std::io::ErrorKind::InvalidInput {
            return Err(e.into());
        }
    }
    child.wait().await?;
    Ok(())
}

fn append_bounded(target: &mut Vec<u8>, truncated: &mut bool, bytes: &[u8], limit: usize) {
    let available = limit.saturating_sub(target.len());
    let count = available.min(bytes.len());
    target.extend_from_slice(&bytes[..count]);
    if count != bytes.len() {
        *truncated = true;
    }
}

#[cfg(windows)]
fn hide_console_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    command
        .as_std_mut()
        .creation_flags(WINDOWS_CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console_window(_command: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn shell_success_reports_status_and_output() {
        let output = run_shell(
            "echo workspace-ready",
            None,
            Duration::from_secs(5),
            CancellationToken::new(),
        )
        .await
        .unwrap();

        assert!(output.success);
        assert_eq!(output.exit_code, Some(0));
        assert!(output.stdout.contains("workspace-ready"));
        assert!(!output.stdout_truncated);
    }

    #[tokio::test]
    async fn nonzero_exit_is_explicit() {
        let output = run_shell(
            "exit 7",
            None,
            Duration::from_secs(5),
            CancellationToken::new(),
        )
        .await
        .unwrap();

        assert!(!output.success);
        assert_eq!(output.exit_code, Some(7));
    }

    #[tokio::test]
    async fn cancellation_stops_execution() {
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        let result = run_shell(
            "echo should-not-complete",
            None,
            Duration::from_secs(5),
            cancellation,
        )
        .await;

        assert!(result.unwrap_err().to_string().contains("cancelled"));
    }

    #[tokio::test]
    async fn output_is_capped_without_blocking_the_child() {
        let output = run_shell_bounded(
            "echo 1234567890",
            None,
            Duration::from_secs(5),
            CancellationToken::new(),
            4,
        )
        .await
        .unwrap();

        assert!(output.success);
        assert_eq!(output.stdout, "1234");
        assert!(output.stdout_truncated);
    }

    #[tokio::test]
    async fn timeout_returns_an_error() {
        #[cfg(windows)]
        let command = "ping -n 3 127.0.0.1 >NUL";
        #[cfg(not(windows))]
        let command = "sleep 2";

        let result = run_shell(
            command,
            None,
            Duration::from_millis(25),
            CancellationToken::new(),
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("timed out"));
    }

    #[tokio::test]
    async fn direct_process_accepts_arguments() {
        #[cfg(windows)]
        let (program, arguments) = ("cmd", vec!["/C".to_owned(), "echo direct".to_owned()]);
        #[cfg(not(windows))]
        let (program, arguments) = ("sh", vec!["-c".to_owned(), "echo direct".to_owned()]);

        let output = run_process(
            program,
            &arguments,
            None,
            DEFAULT_PROCESS_TIMEOUT,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(output.stdout.contains("direct"));
    }
}
