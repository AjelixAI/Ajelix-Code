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
    /// Where the COMPLETE stdout was written when it was truncated, so the
    /// model can read what did not fit instead of guessing.
    #[serde(default)]
    pub stdout_spill: Option<String>,
    #[serde(default)]
    pub stderr_spill: Option<String>,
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
    command.args(args);
    run_command_bounded(command, cwd, timeout, cancellation, output_limit).await
}

/// Drives an already-built command: pipes, cwd, timeout, cancellation.
///
/// Split from the builders above because the shell path must construct its
/// arguments differently (`raw_arg`) while sharing this one I/O loop — two
/// copies of the select-based reader would drift.
async fn run_command_bounded(
    command: Command,
    cwd: Option<&Path>,
    timeout: Duration,
    cancellation: CancellationToken,
    output_limit: usize,
) -> Result<ProcessOutput> {
    run_command_bounded_with_policy(
        command,
        cwd,
        timeout,
        cancellation,
        output_limit,
        crate::sandbox::SandboxPolicy::Unsandboxed,
    )
    .await
}

async fn run_command_bounded_with_policy(
    command: Command,
    cwd: Option<&Path>,
    timeout: Duration,
    cancellation: CancellationToken,
    output_limit: usize,
    policy: crate::sandbox::SandboxPolicy,
) -> Result<ProcessOutput> {
    match run_command_inner(command, cwd, timeout, cancellation, output_limit, policy, None).await? {
        ShellRun::Done(output) => Ok(output),
        ShellRun::HandedOff(_) => Err(error("internal error: unexpected background hand-off")),
    }
}

/// A command that outlived the foreground threshold and is still running.
///
/// Everything needed to keep it going somewhere else WITHOUT restarting it: the
/// live child, its still-open pipes, what it printed so far, and the handle
/// that owns its process tree.
pub(crate) struct HandedOff {
    pub child: Child,
    pub stdout: Option<tokio::process::ChildStdout>,
    pub stderr: Option<tokio::process::ChildStderr>,
    pub stdout_so_far: Vec<u8>,
    pub stderr_so_far: Vec<u8>,
    pub guard: Box<dyn std::any::Any + Send + Sync>,
}

pub(crate) enum ShellRun {
    Done(ProcessOutput),
    HandedOff(HandedOff),
}

/// Run a shell command, but if it is still going after `handoff_after`, return
/// the LIVE process instead of killing it. The caller (the job registry)
/// adopts it, so a slow command is neither restarted nor lost.
pub(crate) async fn run_shell_with_handoff(
    command: &str,
    cwd: Option<&Path>,
    timeout: Duration,
    cancellation: CancellationToken,
    output_limit: usize,
    policy: crate::sandbox::SandboxPolicy,
    handoff_after: Duration,
) -> Result<ShellRun> {
    let cmd = shell_command(command, cwd, policy)?;
    run_command_inner(
        cmd,
        cwd,
        timeout,
        cancellation,
        output_limit,
        policy,
        Some(handoff_after),
    )
    .await
}

async fn run_command_inner(
    mut command: Command,
    cwd: Option<&Path>,
    timeout: Duration,
    cancellation: CancellationToken,
    output_limit: usize,
    policy: crate::sandbox::SandboxPolicy,
    handoff_after: Option<Duration>,
) -> Result<ShellRun> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    hide_console_window(&mut command);
    configure_process_group(&mut command);

    let program = command.as_std().get_program().to_string_lossy().into_owned();
    let mut child = command
        .spawn()
        .map_err(|e| error(format!("failed to start {program}: {e}")))?;
    let tree_guard = ProcessTreeGuard::attach(&child, policy);
    // Take the pipes immediately. On Windows, `wait()` waits for the child's
    // pipe handles to close, so leaving them on the handle made a detached
    // grandchild stall the wait for its entire lifetime — measured: 34ms when
    // taken, 29s when not.
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();

    let mut status = None;
    let mut stdout_bytes = Vec::new();
    let mut stderr_bytes = Vec::new();
    let mut stdout_truncated = false;
    let mut stderr_truncated = false;
    let mut stdout_buffer = [0_u8; 8192];
    let mut stderr_buffer = [0_u8; 8192];
    // The complete streams, kept ONLY while something is being dropped: a
    // bounded run never pays for this.
    let mut stdout_full: Vec<u8> = Vec::new();
    let mut stderr_full: Vec<u8> = Vec::new();
    // A hard ceiling on what we will spill, so a runaway generator cannot fill
    // the disk. Past this, the spill is itself truncated and says so.
    const SPILL_LIMIT: usize = 32 * 1024 * 1024;
    let mut deadline = Box::pin(tokio::time::sleep(timeout));
    let mut handoff = Box::pin(async move {
        match handoff_after {
            Some(after) => tokio::time::sleep(after).await,
            None => std::future::pending::<()>().await,
        }
    });

    // Once the DIRECT child exits, its pipes may still be held open by a
    // grandchild (`start /b some-server`) that inherited them. Waiting for EOF
    // there blocks for the whole timeout even though the command finished
    // instantly — measured: a background-server launch that succeeded in
    // milliseconds was reported as "timed out after 120s". Give the remaining
    // output a short grace period, then stop listening.
    const DRAIN_GRACE: Duration = Duration::from_secs(2);
    let mut drain: Option<std::pin::Pin<Box<tokio::time::Sleep>>> = None;
    let mut detached = false;

    loop {
        if status.is_some() && stdout.is_none() && stderr.is_none() {
            break;
        }

        tokio::select! {
            biased;
            _ = cancellation.cancelled() => {
                tree_guard.terminate_tree();
                stop_child(&mut child).await?;
                return Err(error("process cancelled"));
            }
            _ = &mut deadline => {
                tree_guard.terminate_tree();
                stop_child(&mut child).await?;
                return Err(error(format!(
                    "process timed out after {} ms",
                    timeout.as_millis()
                )));
            }
            // Still running at the hand-off threshold: give the LIVE process to
            // the caller instead of killing it. The pipes stay open and keep
            // being read by whoever adopts it.
            _ = &mut handoff, if status.is_none() => {
                return Ok(ShellRun::HandedOff(HandedOff {
                    child,
                    stdout: stdout.take(),
                    stderr: stderr.take(),
                    stdout_so_far: stdout_full,
                    stderr_so_far: stderr_full,
                    guard: Box::new(tree_guard),
                }));
            }
            _ = async {
                // Poll the PROCESS rather than awaiting its handles: `wait()`
                // on Windows also waits for the child's pipe handles to close,
                // so a detached grandchild stalls it for that grandchild's whole
                // lifetime — measured: 29s, versus 34ms when polling.
                while status.is_none() {
                    match child.try_wait() {
                        Ok(Some(exit)) => {
                            status = Some(exit);
                            break;
                        }
                        Ok(None) => tokio::time::sleep(Duration::from_millis(25)).await,
                        Err(e) => return Err(e),
                    }
                }
                Ok(())
            }, if status.is_none() => {
                // The command itself is done. Start the grace period in case a
                // descendant is holding the pipes.
                drain = Some(Box::pin(tokio::time::sleep(DRAIN_GRACE)));
            }
            _ = async {
                match drain.as_mut() {
                    Some(timer) => timer.as_mut().await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                // A descendant still holds a pipe. Stop reading rather than
                // report a false timeout.
                detached = stdout.is_some() || stderr.is_some();
                break;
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
                    // Capture from the first byte: truncation is only known
                    // once it happens, and by then the head of the bounded copy
                    // has already been dropped.
                    if stdout_full.len() < SPILL_LIMIT {
                        stdout_full.extend_from_slice(&stdout_buffer[..read]);
                    }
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
                    if stderr_full.len() < SPILL_LIMIT {
                        stderr_full.extend_from_slice(&stderr_buffer[..read]);
                    }
                }
            }
        }
    }

    // Release the pipes before the child handle drops. `kill_on_drop` waits on
    // the process it started; with a detached grandchild that means the drop
    // blocks for the grandchild's whole lifetime, which turned a 2s drain into
    // a 30s stall in measurement.
    drop(stdout.take());
    drop(stderr.take());

    let status = status.ok_or_else(|| error("process ended without an exit status"))?;
    if detached {
        // Do not let the handle's Drop wait on a descendant we do not own: it
        // would block this tool call until that process exits. The direct child
        // is already reaped, so nothing leaks.
        let _ = child.start_kill();
        std::mem::forget(child);
        // Say so: the command succeeded, but a still-running descendant is
        // writing to the same pipes, so anything after this point is missing.
        stderr_bytes.extend_from_slice(
            b"\n[the command exited, but a background process it started is still \
running and holding the output. Output shown above may be incomplete.]",
        );
    }
    // Spill the COMPLETE stream when it was cut, so "[truncated]" comes with
    // somewhere to read the rest. Written outside the project on purpose: this
    // is harness state, not the user's file, and it must not appear in their
    // git status.
    let stdout_spill = spill_if_truncated(stdout_truncated, &stdout_full, "stdout");
    let stderr_spill = spill_if_truncated(stderr_truncated, &stderr_full, "stderr");
    let stderr_clean = strip_clixml(&String::from_utf8_lossy(&stderr_bytes));
    if !status.success() {
        let lower = stderr_clean.to_ascii_lowercase();
        if lower.contains("is not recognized") || lower.contains("not found") {
            invalidate_path_cache();
        }
    }

    Ok(ShellRun::Done(ProcessOutput {
        success: status.success(),
        exit_code: status.code(),
        stdout: strip_clixml(&String::from_utf8_lossy(&stdout_bytes)),
        stderr: stderr_clean,
        stdout_truncated,
        stderr_truncated,
        stdout_spill,
        stderr_spill,
    }))
}

/// Why a spill keeps the FULL stream in a separate buffer: the bounded copy is
/// what the model reads, and the file is what it consults when the answer is
/// not in the tail. Without the file, "truncated" is a dead end.
fn spill_if_truncated(truncated: bool, full: &[u8], label: &str) -> Option<String> {
    if !truncated || full.is_empty() {
        return None;
    }
    let dir = std::env::temp_dir().join("ajelix-output");
    std::fs::create_dir_all(&dir).ok()?;
    let name = format!(
        "{label}-{}-{}.log",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_millis()
    );
    let path = dir.join(name);
    std::fs::write(&path, strip_clixml(&String::from_utf8_lossy(full))).ok()?;
    Some(path.to_string_lossy().into_owned())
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
    run_shell_with_sandbox(
        command,
        cwd,
        timeout,
        cancellation,
        output_limit,
        crate::sandbox::SandboxPolicy::Unsandboxed,
    )
    .await
}

/// Executes a shell command under an explicit `SandboxPolicy`.
pub async fn run_shell_with_sandbox(
    command: &str,
    cwd: Option<&Path>,
    timeout: Duration,
    cancellation: CancellationToken,
    output_limit: usize,
    policy: crate::sandbox::SandboxPolicy,
) -> Result<ProcessOutput> {
    let cmd = shell_command(command, cwd, policy)?;
    run_command_bounded_with_policy(cmd, cwd, timeout, cancellation, output_limit, policy).await
}

/// Build the platform shell invocation for `command` (policy check, PowerShell
/// classification, PATH refresh, environment scrubbing) WITHOUT spawning it.
///
/// One builder for every way a shell command can run: the foreground runner and
/// the background job registry both use it, so a command behaves identically
/// whether or not it ends up as a job. Two copies drifted before — jobs ran
/// everything through plain `cmd /C` and skipped the policy check.
pub(crate) fn shell_command(
    command: &str,
    cwd: Option<&Path>,
    policy: crate::sandbox::SandboxPolicy,
) -> Result<Command> {
    crate::sandbox::validate_command(policy, command, cwd)?;

    // On Windows, execute commands directly in PowerShell via `-EncodedCommand`
    // (UTF-16LE base64) so nested quotes, paths with spaces, and remote SSH
    // commands arrive byte-for-byte intact without cmd.exe re-parsing.
    // Explicit `cmd` / `cmd.exe` commands still run through `cmd /C` verbatim,
    // and explicit `powershell -Command "..."` invocations unwrap only the
    // outer wrapper quotes while preserving inner escaped quotes.
    #[cfg(windows)]
    {
        let trimmed = command.trim_start();
        let first_word = trimmed
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches('"')
            .to_ascii_lowercase();
        let first_stem = first_word
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(&first_word)
            .strip_suffix(".exe")
            .unwrap_or(&first_word);

        if first_stem == "cmd" {
            let mut cmd = Command::new("cmd");
            cmd.raw_arg("/C").raw_arg(command);
            refresh_path_from_environment(&mut cmd);
            crate::sandbox::scrub_environment(&mut cmd, policy);
            return Ok(cmd);
        }

        let invocation = classify_powershell(command);
        if let Some(PwshInvocation::Verbatim) = invocation {
            let mut cmd = Command::new("cmd");
            cmd.raw_arg("/C").raw_arg(command);
            refresh_path_from_environment(&mut cmd);
            crate::sandbox::scrub_environment(&mut cmd, policy);
            return Ok(cmd);
        }

        let script = match invocation {
            Some(PwshInvocation::Script(script)) => script,
            _ => command.to_owned(),
        };
        let encoded = encode_powershell(&script);
        let mut cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-EncodedCommand",
        ])
        .arg(encoded);
        refresh_path_from_environment(&mut cmd);
        crate::sandbox::scrub_environment(&mut cmd, policy);
        Ok(cmd)
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = if policy == crate::sandbox::SandboxPolicy::Unsandboxed {
            let mut c = Command::new("sh");
            c.arg("-c").arg(command);
            c
        } else {
            let profile = crate::sandbox::macos_seatbelt_profile(cwd, policy);
            let mut c = Command::new("/usr/bin/sandbox-exec");
            c.arg("-p").arg(profile).arg("/bin/sh").arg("-c").arg(command);
            c
        };
        refresh_path_from_environment(&mut cmd);
        crate::sandbox::scrub_environment(&mut cmd, policy);
        Ok(cmd)
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(command);
        refresh_path_from_environment(&mut cmd);
        crate::sandbox::scrub_environment(&mut cmd, policy);
        Ok(cmd)
    }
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

/// Keep the TAIL of a stream, dropping the oldest bytes once over the limit.
///
/// Tail, not head: build and test logs put the failure at the END, so keeping
/// the first megabyte of a long compiler run preserves the part that says
/// nothing went wrong yet. Byte accounting is exact, so the caller can report
/// how much was dropped.
fn append_bounded(target: &mut Vec<u8>, truncated: &mut bool, bytes: &[u8], limit: usize) {
    if limit == 0 {
        *truncated = *truncated || !bytes.is_empty();
        return;
    }
    target.extend_from_slice(bytes);
    if target.len() > limit {
        let excess = target.len() - limit;
        target.drain(..excess);
        *truncated = true;
    }
}

/// Strip PowerShell's CLIXML progress serialisation from captured output.
///
/// A non-interactive PowerShell run that is not launched through our
/// `-EncodedCommand` path (for example `powershell -Command "..." & other` in a
/// genuine cmd pipeline, which must keep cmd semantics) writes progress records
/// as an XML blob on stderr. That blob is not an error and not information —
/// but it reaches the model as hundreds of characters of apparent failure.
///
/// Removes the `#< CLIXML ... ` block and keeps whatever real text surrounds it.
pub(crate) fn strip_clixml(text: &str) -> String {
    const MARKER: &str = "#< CLIXML";
    if !text.contains(MARKER) {
        return text.to_owned();
    }

    let mut kept: Vec<&str> = Vec::new();
    let mut skipping = false;
    for line in text.lines() {
        if !skipping {
            if line.trim_start().starts_with(MARKER) {
                // The blob may begin on this same line.
                skipping = !line.contains("</Objs>");
                continue;
            }
            kept.push(line);
        } else if line.contains("</Objs>") {
            skipping = false;
        }
    }

    if kept.is_empty() {
        return String::new();
    }
    let mut out = kept.join("\n");
    out.push('\n');
    out
}

/// Split a command line into argv tokens, honouring double quotes.
///
/// Deliberately small: this only has to be accurate enough to find the token
/// AFTER a switch, which is all the caller needs. It is not a general shell
/// parser and must not grow into one.
///
/// Why tokenising replaced prefix matching: the old code walked the string with
/// `starts_with` over a hardcoded switch list. A switch nobody had added —
/// `-ExecutionPolicy` — broke the walk, so `powershell -ExecutionPolicy Bypass
/// -File x.ps1` had its SWITCHES encoded as the script body and PowerShell was
/// asked to run the literal text `-ExecutionPolicy Bypass -File x.ps1`. A
/// tokeniser cannot miss a flag: it sees every token, and the switch list is
/// only consulted for the ones it recognises.
#[cfg(all(windows, test))]
fn split_command_line(command: &str) -> Vec<String> {
    split_command_spans(command)
        .into_iter()
        .map(|(tok, _, _)| tok)
        .collect()
}

/// Split a command line into `(token, start_byte, end_byte)` spans while
/// respecting double quotes and `\"` escapes.
#[cfg(windows)]
fn split_command_spans(command: &str) -> Vec<(String, usize, usize)> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut tok_start: Option<usize> = None;
    let mut chars = command.char_indices().peekable();

    while let Some((idx, ch)) = chars.next() {
        match ch {
            '\\' if in_quotes => {
                if tok_start.is_none() {
                    tok_start = Some(idx);
                }
                if let Some(&(_, '"')) = chars.peek() {
                    chars.next();
                    current.push('"');
                } else {
                    current.push('\\');
                }
            }
            '"' => {
                if tok_start.is_none() {
                    tok_start = Some(idx);
                }
                in_quotes = !in_quotes;
            }
            c if c.is_whitespace() && !in_quotes => {
                if let Some(start) = tok_start.take() {
                    tokens.push((std::mem::take(&mut current), start, idx));
                }
            }
            c => {
                if tok_start.is_none() {
                    tok_start = Some(idx);
                }
                current.push(c);
            }
        }
    }
    if let Some(start) = tok_start {
        tokens.push((current, start, command.len()));
    }
    tokens
}

/// Unwrap one layer of outer `"..."` (unescaping `\"` -> `"`) or `'...'` from
/// a raw `-Command` payload while leaving all inner quotes and whitespace intact.
#[cfg(windows)]
fn unwrap_command_script(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\\' && matches!(chars.peek(), Some('"')) {
                chars.next();
                out.push('"');
            } else {
                out.push(ch);
            }
        }
        return out;
    }
    if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        return trimmed[1..trimmed.len() - 1].to_owned();
    }
    trimmed.to_owned()
}

/// Switches that consume the NEXT token as their value.
///
/// A separate list from the self-contained switches, because consuming one
/// token too few leaves the value behind as script text — the exact failure
/// that broke `-ExecutionPolicy Bypass -File …`.
#[cfg(windows)]
const PWSH_SWITCHES_WITH_VALUE: &[&str] = &[
    "-executionpolicy",
    "-windowstyle",
    "-inputformat",
    "-outputformat",
    "-version",
    "-psconsolefile",
    "-configurationname",
    "-workingdirectory",
    "-settingsfile",
    "-custompipename",
];

/// Switches the wrapper handles itself; dropped from the script.
#[cfg(windows)]
const PWSH_SELF_SWITCHES: &[&str] = &[
    "-noprofile",
    "-noninteractive",
    "-nologo",
    "-noexit",
    "-mta",
    "-sta",
    "-noni",
];

/// Flags that introduce inline script text that follows.
#[cfg(windows)]
const PWSH_SCRIPT_FLAGS: &[&str] = &["-command", "-c"];

/// Flags whose payload must be passed through verbatim (never re-encoded).
#[cfg(windows)]
const PWSH_VERBATIM_FLAGS: &[&str] = &["-file", "-encodedcommand", "-enc", "-ec"];

/// How a leading PowerShell invocation should be executed.
#[cfg(windows)]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PwshInvocation {
    /// Run the given script text via `-EncodedCommand`.
    Script(String),
    /// Leave the whole command to the OS shell verbatim.
    ///
    /// Used for `-File`: a script PATH contains no shell operators, so cmd's
    /// re-parsing cannot corrupt it, and `-ExecutionPolicy Bypass` reaches
    /// PowerShell intact. Verified: `cmd /C "powershell … -File x.ps1"` runs,
    /// while the same string through `-EncodedCommand` failed because the
    /// switches were being encoded as the script.
    Verbatim,
}

/// If the command invokes PowerShell, decide how to run it.
///
/// Only a LEADING invocation counts: a PowerShell call in the middle of a cmd
/// pipeline must keep its cmd semantics.
#[cfg(windows)]
fn classify_powershell(command: &str) -> Option<PwshInvocation> {
    let spans = split_command_spans(command);
    let first = spans.first()?.0.to_ascii_lowercase();
    // `powershell.exe` and a path to it ("C:\\…\\powershell.exe") both count:
    // the executable's own file stem is what matters, not the directory.
    let program = first.rsplit(['\\', '/']).next().unwrap_or(&first);
    let program = program.strip_suffix(".exe").unwrap_or(program);
    if program != "powershell" && program != "pwsh" {
        return None;
    }

    // Walk the switches, tracking exact byte spans so the raw script tail
    // preserves all inner quotes, backslashes, and whitespace verbatim.
    let mut index = 1;
    while index < spans.len() {
        let token = spans[index].0.to_ascii_lowercase();
        if PWSH_SCRIPT_FLAGS.contains(&token.as_str()) {
            let after_flag = spans[index].2;
            let raw_tail = command.get(after_flag..).unwrap_or("").trim();
            if raw_tail.is_empty() {
                return None;
            }
            return Some(PwshInvocation::Script(unwrap_command_script(raw_tail)));
        }
        if PWSH_VERBATIM_FLAGS.contains(&token.as_str()) {
            return Some(PwshInvocation::Verbatim);
        }
        if PWSH_SWITCHES_WITH_VALUE.contains(&token.as_str()) {
            index += 2;
            continue;
        }
        if PWSH_SELF_SWITCHES.contains(&token.as_str()) {
            index += 1;
            continue;
        }
        // An unrecognised leading switch (`-Foo`) is not ours to interpret: run
        // the command verbatim so PowerShell sees exactly what the model wrote.
        if token.starts_with('-') {
            return Some(PwshInvocation::Verbatim);
        }
        // Bare text after the program name is an implicit -Command.
        let raw_tail = command.get(spans[index].1..).unwrap_or("").trim();
        return if raw_tail.is_empty() {
            None
        } else {
            Some(PwshInvocation::Script(unwrap_command_script(raw_tail)))
        };
    }
    // `powershell` with nothing after it: interactive prompts are never what a
    // tool call means, so fall through rather than hang.
    None
}

/// Base64 the script as UTF-16LE, which is what `-EncodedCommand` expects.
#[cfg(windows)]
fn encode_powershell(script: &str) -> String {
    use base64::Engine as _;
    let wrapped = format!("$ProgressPreference = 'SilentlyContinue'; {script}");
    let utf16: Vec<u8> = wrapped
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    base64::engine::general_purpose::STANDARD.encode(utf16)
}

/// Owns an OS-level process-tree handle so timeout or cancellation terminates
/// the shell AND all of its descendant processes (preventing orphaned builds,
/// test runners, or child shells). On normal completion the handle closes
/// cleanly without disturbing intentionally detached background servers.
struct ProcessTreeGuard {
    #[cfg(windows)]
    job: windows_sys::Win32::Foundation::HANDLE,
    #[cfg(not(windows))]
    pgid: Option<i32>,
}

// SAFETY: Win32 job handles and Unix process group IDs are kernel references
// safe to move across threads (only mutated via atomic OS syscalls / Drop).
unsafe impl Send for ProcessTreeGuard {}
unsafe impl Sync for ProcessTreeGuard {}

impl ProcessTreeGuard {
    fn attach(child: &Child, _policy: crate::sandbox::SandboxPolicy) -> Self {
        #[cfg(windows)]
        {
            use std::ptr::null_mut;
            use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
            use windows_sys::Win32::System::JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW,
            };
            use windows_sys::Win32::System::Threading::{
                OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
            };

            let mut job = null_mut();
            if let Some(pid) = child.id() {
                unsafe {
                    let h_job = CreateJobObjectW(null_mut(), std::ptr::null());
                    if !h_job.is_null() && h_job != INVALID_HANDLE_VALUE {
                        crate::sandbox::harden_windows_job_object(h_job, _policy);
                        let h_proc =
                            OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
                        if !h_proc.is_null() {
                            if AssignProcessToJobObject(h_job, h_proc) != 0 {
                                job = h_job;
                            } else {
                                CloseHandle(h_job);
                            }
                            CloseHandle(h_proc);
                        } else {
                            CloseHandle(h_job);
                        }
                    }
                }
            }
            Self { job }
        }
        #[cfg(not(windows))]
        {
            Self {
                pgid: child.id().map(|id| id as i32),
            }
        }
    }

    fn terminate_tree(&self) {
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::JobObjects::TerminateJobObject;
            if !self.job.is_null() {
                unsafe {
                    let _ = TerminateJobObject(self.job, 1);
                }
            }
        }
        #[cfg(not(windows))]
        {
            if let Some(pgid) = self.pgid {
                // Kill the entire process group. Try `kill -9 -- -<pgid>` first,
                // then POSIX `sh -c "kill -9 -<pgid>"` (for util-linux/BusyBox
                // `kill` builds that reject `--`), then direct PID as last resort.
                let group_ok = std::process::Command::new("kill")
                    .args(["-9", "--", &format!("-{pgid}")])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                if !group_ok {
                    let sh_ok = std::process::Command::new("sh")
                        .args(["-c", &format!("kill -9 -{pgid} 2>/dev/null")])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                        .is_ok_and(|s| s.success());
                    if !sh_ok {
                        let _ = std::process::Command::new("kill")
                            .args(["-9", &pgid.to_string()])
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .status();
                    }
                }
            }
        }
    }
}

#[cfg(windows)]
impl Drop for ProcessTreeGuard {
    fn drop(&mut self) {
        if !self.job.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.job);
            }
            self.job = std::ptr::null_mut();
        }
    }
}

#[cfg(unix)]
pub(crate) fn configure_process_group(command: &mut Command) {
    command.process_group(0);
}

#[cfg(not(unix))]
pub(crate) fn configure_process_group(_command: &mut Command) {}

/// Give the shell the CURRENT user and machine PATH, not the one this process
/// inherited at launch.
///
/// Reads the Windows Registry directly (`RegGetValueW`) with a 15-second
/// in-memory cache (~0.1 ms) instead of spawning two synchronous PowerShell
/// processes on every command (~400–800 ms each). Cache invalidates immediately
/// whenever a command fails with "not recognized" / "not found" so freshly
/// installed toolchains (e.g. `winget`) are discovered on the very next call.
#[cfg(windows)]
fn path_cache() -> &'static std::sync::Mutex<Option<(std::time::Instant, String)>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<(std::time::Instant, String)>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(None))
}

/// Clear the cached Windows Registry PATH so the next shell command re-reads it.
pub fn invalidate_path_cache() {
    #[cfg(windows)]
    if let Ok(mut guard) = path_cache().lock() {
        *guard = None;
    }
}

#[cfg(windows)]
fn read_registry_string(
    root: windows_sys::Win32::System::Registry::HKEY,
    subkey: &str,
    value: &str,
) -> Option<String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
    };

    let subkey_w: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let value_w: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    let mut byte_len: u32 = 0;

    let status = unsafe {
        RegGetValueW(
            root,
            subkey_w.as_ptr(),
            value_w.as_ptr(),
            flags,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut byte_len,
        )
    };
    if status != ERROR_SUCCESS || byte_len < 2 {
        return None;
    }

    let mut buf: Vec<u16> = vec![0u16; (byte_len as usize).div_ceil(2)];
    let status = unsafe {
        RegGetValueW(
            root,
            subkey_w.as_ptr(),
            value_w.as_ptr(),
            flags,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut byte_len,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let text = String::from_utf16_lossy(&buf[..len]).trim().to_owned();
    if text.is_empty() { None } else { Some(text) }
}

#[cfg(windows)]
fn resolve_fresh_windows_path() -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    const CACHE_TTL: Duration = Duration::from_secs(15);
    if let Ok(guard) = path_cache().lock() {
        if let Some((at, cached)) = guard.as_ref() {
            if at.elapsed() < CACHE_TTL {
                return Some(cached.clone());
            }
        }
    }

    let mut parts: Vec<String> = Vec::new();
    if let Some(machine) = read_registry_string(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
        "Path",
    ) {
        parts.push(machine);
    }
    if let Some(user) = read_registry_string(HKEY_CURRENT_USER, "Environment", "Path") {
        parts.push(user);
    }
    if parts.is_empty() {
        return None;
    }
    let combined = parts.join(";");
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let inherited = inherited.to_string_lossy();
    let full = if inherited.is_empty() {
        combined
    } else {
        format!("{combined};{inherited}")
    };
    if let Ok(mut guard) = path_cache().lock() {
        *guard = Some((std::time::Instant::now(), full.clone()));
    }
    Some(full)
}

#[cfg(windows)]
fn refresh_path_from_environment(command: &mut Command) {
    if let Some(full) = resolve_fresh_windows_path() {
        command.env("PATH", full);
    }
}

#[cfg(not(windows))]
fn refresh_path_from_environment(command: &mut Command) {
    // GUI apps on macOS (Finder/Dock) and many Linux desktop launchers inherit a
    // minimal `/usr/bin:/bin` PATH that misses Homebrew, cargo, pip/uv, and
    // user-local tools. Append standard existing developer bin directories once
    // without spawning an interactive login shell (which can hang on prompts).
    let current = std::env::var_os("PATH").unwrap_or_default();
    let mut entries: Vec<std::path::PathBuf> = std::env::split_paths(&current).collect();
    let mut extras: Vec<std::path::PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) {
        extras.push(home.join(".local/bin"));
        extras.push(home.join(".cargo/bin"));
        extras.push(home.join("bin"));
    }
    extras.push(std::path::PathBuf::from("/opt/homebrew/bin"));
    extras.push(std::path::PathBuf::from("/opt/homebrew/sbin"));
    extras.push(std::path::PathBuf::from("/usr/local/bin"));
    let mut changed = false;
    for dir in extras {
        if dir.is_dir() && !entries.iter().any(|existing| existing == &dir) {
            entries.push(dir);
            changed = true;
        }
    }
    if changed {
        if let Ok(joined) = std::env::join_paths(entries) {
            command.env("PATH", joined);
        }
    }
}

#[cfg(windows)]
pub(crate) fn hide_console_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    command
        .as_std_mut()
        .creation_flags(WINDOWS_CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub(crate) fn hide_console_window(_command: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::*;

    /// The classifier decides HOW a PowerShell command runs, and getting it
    /// wrong is invisible until a specific flag appears — which is how
    /// `-ExecutionPolicy Bypass -File x.ps1` came to encode its own switches as
    /// the script and fail. Every shape below is one the model actually emits.
    #[cfg(windows)]
    #[test]
    fn powershell_invocations_are_classified_by_shape() {
        use PwshInvocation::{Script, Verbatim};

        // -File runs a script path: verbatim, so cmd passes the switches through.
        assert_eq!(
            classify_powershell("powershell -NoProfile -ExecutionPolicy Bypass -File make.ps1"),
            Some(Verbatim)
        );
        assert_eq!(
            classify_powershell("pwsh -File .\\build.ps1"),
            Some(Verbatim)
        );

        // -Command: the text after it is the script, switches consumed.
        assert_eq!(
            classify_powershell("powershell -NoProfile -Command \"Write-Output hi\""),
            Some(Script("Write-Output hi".into()))
        );
        assert_eq!(
            classify_powershell("powershell -ExecutionPolicy Bypass -Command Get-Date"),
            Some(Script("Get-Date".into()))
        );
        // -c is the short form.
        assert_eq!(
            classify_powershell("powershell -c \"Get-ChildItem\""),
            Some(Script("Get-ChildItem".into()))
        );

        // Bare text after the program is an implicit -Command.
        assert_eq!(
            classify_powershell("powershell Write-Output hi"),
            Some(Script("Write-Output hi".into()))
        );

        // A full path to the binary still counts as PowerShell.
        assert_eq!(
            classify_powershell(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe -Command Get-Date"),
            Some(Script("Get-Date".into()))
        );

        // Nested escaped double quotes inside -Command "..." must be preserved intact.
        assert_eq!(
            classify_powershell(
                r#"powershell -NoProfile -Command "& 'C:\Program Files\PuTTY\plink.exe' -batch \"echo 'hi'\"""#
            ),
            Some(Script(
                r#"& 'C:\Program Files\PuTTY\plink.exe' -batch "echo 'hi'""#.into()
            ))
        );
        // -EncodedCommand must pass through Verbatim (never double-encoded).
        assert_eq!(
            classify_powershell("powershell -NoProfile -EncodedCommand UwB2AGUA"),
            Some(Verbatim)
        );

        // Not PowerShell at all: leave it to direct PowerShell execution.
        assert_eq!(classify_powershell("echo hello"), None);
        assert_eq!(classify_powershell("dir /b"), None);
        // A PowerShell call that is not LEADING keeps cmd semantics.
        assert_eq!(classify_powershell("echo hi && powershell -Command x"), None);
    }

    /// Tokenising must not invent or lose arguments.
    #[cfg(windows)]
    #[test]
    fn command_line_splits_on_unquoted_whitespace_only() {
        assert_eq!(split_command_line("a b c"), vec!["a", "b", "c"]);
        assert_eq!(
            split_command_line("powershell -Command \"Get-ChildItem | Select Name\""),
            vec!["powershell", "-Command", "Get-ChildItem | Select Name"]
        );
        // Collapsing runs of whitespace is safe here: PowerShell re-parses the
        // joined text, so `a  b` and `a b` are the same script.
        assert_eq!(split_command_line("a   b"), vec!["a", "b"]);
        assert_eq!(split_command_line("  "), Vec::<String>::new());
    }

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

    /// Quotes must reach the shell untouched.
    ///
    /// Regression: `Command::arg` applies MSVC quoting rules, so `cmd.exe`
    /// received `\"hello world\"` and every quoted argument broke —
    /// `findstr /C:"FAILED"`, `find /i "x"`, `python -c "..."`. Measured on
    /// the shipped build: 23 of 89 tool calls failed this way. The shell is
    /// passed via `raw_arg`, and this test is what keeps it that way.
    #[tokio::test]
    async fn quoted_arguments_reach_the_shell_unmangled() {
        #[cfg(windows)]
        let command = "echo \"hello world\"";
        #[cfg(not(windows))]
        let command = "echo \"hello world\"";

        let output = run_shell(command, None, Duration::from_secs(5), CancellationToken::new())
            .await
            .unwrap();

        let stdout = output.stdout.trim();
        assert!(
            stdout.contains("hello world"),
            "the shell must see the words, got {stdout:?}"
        );
        assert!(
            !stdout.contains("\\\""),
            "backslash-escaped quotes mean the arg was re-quoted: {stdout:?}"
        );
    }

    /// A quoted search term has to survive, because that is the exact shape
    /// that failed in the field.
    #[tokio::test]
    async fn a_quoted_search_term_still_matches() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("t.txt"), "FAILED here\nok\n").unwrap();

        #[cfg(windows)]
        let command = "findstr /I /C:\"FAILED\" t.txt";
        #[cfg(not(windows))]
        let command = "grep -i \"FAILED\" t.txt";

        let output = run_shell(
            command,
            Some(dir.path()),
            Duration::from_secs(5),
            CancellationToken::new(),
        )
        .await
        .unwrap();

        assert!(output.success, "stderr: {}", output.stderr);
        assert!(output.stdout.contains("FAILED"), "stdout: {:?}", output.stdout);
    }

    /// A truncated stream keeps its TAIL and spills the whole thing to a file.
    ///
    /// Tail, because a build log's failure is at the end. Spill, because
    /// "[truncated]" with nowhere to look is a dead end for the model.
    #[tokio::test]
    async fn truncation_keeps_the_tail_and_spills_the_whole_stream() {
        #[cfg(windows)]
        let command = r#"1..400 | ForEach-Object { "line-$_" }"#;
        #[cfg(not(windows))]
        let command = "awk 'BEGIN{for(i=1;i<=400;i++) print \"line-\"i}'";

        let output = run_shell_bounded(
            command,
            None,
            Duration::from_secs(30),
            CancellationToken::new(),
            64,
        )
        .await
        .unwrap();

        assert!(output.stdout_truncated, "400 lines must not fit in 64 bytes");
        // The tail holds the LAST lines, not the first.
        assert!(output.stdout.contains("line-400"), "tail missing: {:?}", output.stdout);
        assert!(!output.stdout.contains("line-1\r\nline-2"), "kept the head instead");

        // The complete stream is on disk and readable.
        let spill = output.stdout_spill.expect("a truncated stream must spill");
        let full = std::fs::read_to_string(&spill).unwrap();
        assert!(full.contains("line-1\r\n") || full.contains("line-1\n"), "spill lost the head");
        assert!(full.contains("line-400"), "spill lost the tail");
        assert!(full.len() > output.stdout.len(), "spill must be complete");
        let _ = std::fs::remove_file(spill);
    }

    /// PowerShell's CLIXML progress blob must not reach the model as output.
    ///
    /// Measured: a genuine cmd pipeline containing `powershell -Command` wrote
    /// a multi-hundred-character `<Objs ...>` blob to stderr, which the model
    /// then had to reason about as if it were an error.
    #[test]
    fn clixml_progress_blobs_are_stripped() {
        let noisy = "#< CLIXML\n<Objs Version=\"1.1.0.1\" xmlns=\"http://x\"><Obj S=\"progress\"><MS><S>Preparing modules</S></MS></Obj></Objs>\n";
        assert_eq!(strip_clixml(noisy), "");

        // Real text around the blob survives.
        let mixed = format!("real error line\n{noisy}");
        let cleaned = strip_clixml(&mixed);
        assert!(cleaned.contains("real error line"), "{cleaned:?}");
        assert!(!cleaned.contains("<Objs"), "{cleaned:?}");

        // Output with no CLIXML is returned unchanged.
        assert_eq!(strip_clixml("plain output\n"), "plain output\n");
    }

    /// A command that starts a background process must not look like a hang.
    ///
    /// Measured: `start /b server.exe` succeeded instantly, but the server
    /// inherited stdout, so the read loop waited for EOF until the full 120s
    /// timeout fired and reported a timeout for a command that had worked.
    ///
    /// The assertion is on THIS function's latency, not the test's: the
    /// grandchild inherits the harness's own pipes, and the harness waits for
    /// those after the test body returns. That is the harness's problem, not the
    /// tool's, so measuring the test wall time would test the wrong thing.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_detached_grandchild_does_not_report_a_timeout() {
        let started = std::time::Instant::now();
        let output = run_shell(
            r#"cmd /c "start /b ping -n 20 127.0.0.1 > nul""#,
            None,
            Duration::from_secs(120),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        let elapsed = started.elapsed();

        assert!(
            output.success,
            "the launch itself succeeded; stderr: {}",
            output.stderr
        );
        assert!(
            elapsed < Duration::from_secs(10),
            "must not wait for the whole timeout, took {elapsed:?}"
        );
        assert!(
            output.stderr.contains("still running"),
            "must say a background process is holding the pipe: {}",
            output.stderr
        );
    }

    /// PowerShell must receive its script intact, not through cmd.exe.
    ///
    /// Measured: a `powershell -Command "(Get-Content x) -replace ..."` had its
    /// argument torn apart by cmd's parser, which then ran `findstr` on a
    /// fragment and failed. The script now travels as base64, so no quoting
    /// rule between here and PowerShell can reinterpret it.
    #[cfg(windows)]
    #[tokio::test]
    async fn powershell_gets_its_script_whole() {
        // A pipe and a quoted string: exactly what cmd's parser destroyed.
        let output = run_shell(
            r#"powershell -NoProfile -Command "('alpha','beta' | Measure-Object).Count""#,
            None,
            Duration::from_secs(60),
            CancellationToken::new(),
        )
        .await
        .unwrap();

        assert!(
            output.stdout.trim().contains('2'),
            "PowerShell must have evaluated the pipeline, stdout: {:?}",
            output.stdout
        );
        // The real regression: cmd-level tools ran on fragments of the script.
        let stderr = output.stderr.to_lowercase();
        for leaked in ["findstr", "is not recognized as an internal"] {
            assert!(
                !stderr.contains(leaked),
                "a cmd-level tool ran instead of PowerShell ({leaked}): {}",
                output.stderr
            );
        }
        // CLIXML progress records must not reach the model as errors either.
        assert!(
            !output.stderr.contains("CLIXML"),
            "progress noise leaked to stderr: {}",
            output.stderr
        );
    }

    /// A tool installed AFTER the app started must still be found.
    ///
    /// Regression: the shell inherited this process's environment, so a
    /// `winget` install mid-session was invisible — the agent was told the tool
    /// did not exist and repeated the search. Measured: six turns spent hunting
    /// for a Go toolchain that was already on the machine PATH.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_tool_installed_after_launch_is_visible_to_the_shell() {
        // Go is on the machine PATH here but not necessarily in this test
        // process's inherited environment, which is exactly the condition.
        let on_machine_path = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[Environment]::GetEnvironmentVariable('Path','Machine')",
            ])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains("go\\bin"))
            .unwrap_or(false);
        if !on_machine_path {
            return; // nothing on the machine PATH to prove it with
        }

        let output = run_shell(
            "where go",
            None,
            Duration::from_secs(30),
            CancellationToken::new(),
        )
        .await
        .unwrap();

        assert!(
            output.success,
            "the shell must see a tool the machine PATH lists; stderr: {}",
            output.stderr
        );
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
    async fn output_is_capped_to_its_tail_without_blocking_the_child() {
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
        // The TAIL survives, not the head: a build log's failure is at the end,
        // so keeping "1234" would preserve the part that contains no error.
        #[cfg(windows)]
        assert_eq!(output.stdout, "90\r\n");
        #[cfg(not(windows))]
        assert_eq!(output.stdout, "890\n");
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

    #[cfg(windows)]
    #[tokio::test]
    async fn registry_path_refresh_is_fast_and_cached() {
        invalidate_path_cache();
        let first = resolve_fresh_windows_path().expect("Windows registry PATH should resolve");
        assert!(!first.is_empty());

        let start = std::time::Instant::now();
        for _ in 0..10 {
            let p = resolve_fresh_windows_path().unwrap();
            assert_eq!(p, first);
        }
        assert!(
            start.elapsed() < Duration::from_millis(25),
            "10 cached PATH lookups should take <25ms, took {:?}",
            start.elapsed()
        );
    }

    #[tokio::test]
    async fn timeout_kills_entire_process_tree() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("survived.txt");
        #[cfg(windows)]
        let command = format!(
            "powershell -NoProfile -Command \"Start-Sleep -Seconds 3; Set-Content -Path '{}' -Value 'leaked'\"",
            marker.display()
        );
        #[cfg(not(windows))]
        let command = format!("sh -c 'sleep 2 && echo leaked > \"{}\"'", marker.display());

        let res = run_shell(
            &command,
            Some(dir.path()),
            Duration::from_millis(200),
            CancellationToken::new(),
        )
        .await;
        assert!(res.is_err());
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(
            !marker.exists(),
            "grandchild process survived timeout and wrote marker"
        );
    }

    #[tokio::test]
    async fn sandboxed_shell_scrubs_api_keys_from_child_environment() {
        std::env::set_var("AJELIX_API_KEY", "secret-token-value");
        #[cfg(windows)]
        let command = "echo [%AJELIX_API_KEY%]";
        #[cfg(not(windows))]
        let command = "echo \"[$AJELIX_API_KEY]\"";

        let out = run_shell_with_sandbox(
            command,
            None,
            Duration::from_secs(5),
            CancellationToken::new(),
            DEFAULT_PROCESS_OUTPUT_LIMIT,
            crate::sandbox::SandboxPolicy::WorkspaceWrite,
        )
        .await
        .unwrap();
        assert!(
            !out.stdout.contains("secret-token-value"),
            "sandboxed child must not inherit AJELIX_API_KEY: {:?}",
            out.stdout
        );
    }
}
