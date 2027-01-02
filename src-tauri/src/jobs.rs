//! Background jobs: start a command, come back for its output later.
//!
//! Why this exists: a four-minute test suite forced the agent to sit and wait,
//! burning a full turn on nothing, and a command that outlived the shell timeout
//! was killed outright — losing work that was almost done. A job detaches the
//! process, writes its output where it can be read in pieces, and lets the model
//! carry on with something else.
//!
//! Design constraints, all learned from what breaks in practice:
//!
//! * Output goes to a FILE, not memory. A job may run longer than the app and
//!   may produce more than we would ever hold; the file is also what makes
//!   `job_output` able to page from an offset instead of re-reading everything.
//! * The registry is BOUNDED. An agent that starts job after job would otherwise
//!   accumulate processes and files until the machine dies. Oldest finished jobs
//!   are reaped first.
//! * A job never blocks the caller. `start` returns as soon as the process is
//!   spawned.

use crate::error::{error, Result};
use tokio_util::sync::CancellationToken;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How many jobs may exist at once. Beyond this, finished jobs are reaped
/// oldest-first; if none are finished, the call is refused rather than silently
/// leaving the process running untracked.
const MAX_JOBS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    Running,
    Exited(i32),
    Failed,
    Killed,
}

impl JobStatus {
    pub fn is_running(self) -> bool {
        matches!(self, JobStatus::Running)
    }

    pub fn label(self) -> String {
        match self {
            JobStatus::Running => "running".into(),
            JobStatus::Exited(0) => "exited 0".into(),
            JobStatus::Exited(code) => format!("exited {code}"),
            JobStatus::Failed => "failed to start".into(),
            JobStatus::Killed => "killed".into(),
        }
    }
}

struct Job {
    id: String,
    command: String,
    output: PathBuf,
    /// Which chat started this job. A completion is delivered to THAT chat:
    /// into its live run if one exists, otherwise as a new turn.
    chat_id: String,
    notified: bool,
    started: Instant,
    status: JobStatus,
    child: Option<std::process::Child>,
    pid: Option<u32>,
    /// Set when the process was ADOPTED from the foreground: it is not our
    /// std child, so a background task reports its exit code here instead.
    exit: Option<std::sync::Arc<Mutex<Option<Option<i32>>>>>,
}

/// One job as reported to the model.
pub struct JobView {
    pub id: String,
    pub command: String,
    pub status: String,
    pub running_for: Duration,
    /// The chat that started it — `wait_for_jobs` only watches its own.
    pub chat_id: String,
    /// Last non-empty line printed so far, so a wait can say what it is waiting on.
    pub last_output: String,
    /// Seconds elapsed since the job last wrote any output (used to flag hung processes).
    pub idle_for: Duration,
}

/// Where a settled job's `(chat_id, summary)` is sent.
pub type CompletionHandler = tokio::sync::mpsc::UnboundedSender<(String, String)>;

/// What `wait_for_settled` found.
pub struct WaitReport {
    pub jobs: Vec<JobView>,
    pub settled: Vec<String>,
    pub timed_out: bool,
    pub nothing_running: bool,
}

pub struct JobRegistry {
    jobs: Mutex<Vec<Job>>,
    dir: PathBuf,
    counter: Mutex<u64>,
    /// Called when a job settles: `(chat_id, summary)`. The HOST decides what
    /// that means — deliver into the live run, or start a new turn. The
    /// registry must not know about runs.
    completion: Mutex<Option<CompletionHandler>>,
}

impl JobRegistry {
    pub fn new(dir: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&dir)
            .map_err(|e| error(format!("creating job directory {}: {e}", dir.display())))?;
        Ok(Self {
            jobs: Mutex::new(Vec::new()),
            dir,
            counter: Mutex::new(0),
            completion: Mutex::new(None),
        })
    }

    /// Start a command in the background, returning its id immediately.
    pub fn start(&self, command: &str, cwd: &Path) -> Result<String> {
        self.start_for_chat("", command, cwd)
    }

    /// Start a job owned by @chat_id, so its completion can be routed back.
    pub fn start_for_chat(&self, chat_id: &str, command: &str, cwd: &Path) -> Result<String> {
        let id = self.next_id()?;
        let output = self.dir.join(format!("{id}.log"));

        {
            let mut jobs = self.jobs.lock().map_err(|_| error("job registry poisoned"))?;
            Self::make_room(&mut jobs)?;
        }

        let file = std::fs::File::create(&output)
            .map_err(|e| error(format!("creating job log {}: {e}", output.display())))?;
        let file_err = file
            .try_clone()
            .map_err(|e| error(format!("duplicating job log handle: {e}")))?;

        // The SAME shell builder the foreground runner uses (policy check,
        // PowerShell handling, PATH refresh, environment scrubbing), so a
        // command behaves identically whether or not it is a job. Two copies
        // drifted before: jobs ran everything through plain `cmd /C`.
        let mut cmd = crate::process::shell_command(
            command,
            Some(cwd),
            crate::sandbox::SandboxPolicy::WorkspaceWrite,
        )?;
        crate::process::hide_console_window(&mut cmd);
        crate::process::configure_process_group(&mut cmd);
        cmd.current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(file_err))
            .kill_on_drop(false);

        let child = cmd
            .as_std_mut()
            .spawn()
            .map_err(|e| error(format!("starting background job: {e}")))?;
        let pid = Some(child.id());

        let mut jobs = self.jobs.lock().map_err(|_| error("job registry poisoned"))?;
        jobs.push(Job {
            id: id.clone(),
            command: command.to_owned(),
            output,
            started: Instant::now(),
            status: JobStatus::Running,
            child: Some(child),
            chat_id: chat_id.to_owned(),
            notified: false,
            pid,
            exit: None,
        });
        Ok(id)
    }

    fn next_id(&self) -> Result<String> {
        let mut counter = self
            .counter
            .lock()
            .map_err(|_| error("job counter poisoned"))?;
        *counter += 1;
        Ok(format!("job-{}", *counter))
    }

    /// Take over a command that has ALREADY been running in the foreground,
    /// without restarting it.
    ///
    /// The shell tool waits up to a threshold; past it the old code killed the
    /// process and started a second copy as a job, so the first minute of work
    /// was thrown away and anything non-idempotent (a migration, a load test,
    /// an install) ran twice. Here the SAME process continues: what it printed
    /// so far is written to the log, and its pipes keep being copied into it.
    ///
    /// Must be called from within the tokio runtime that owns the child.
    pub(crate) fn adopt(
        &self,
        chat_id: &str,
        command: &str,
        handed: crate::process::HandedOff,
        max_remaining: Option<Duration>,
    ) -> Result<String> {
        use std::io::Write;
        use std::sync::Arc;
        use tokio::io::AsyncReadExt;

        let id = self.next_id()?;
        let output = self.dir.join(format!("{id}.log"));
        {
            let mut jobs = self.jobs.lock().map_err(|_| error("job registry poisoned"))?;
            Self::make_room(&mut jobs)?;
        }
        let mut log = std::fs::File::create(&output)
            .map_err(|e| error(format!("creating job log {}: {e}", output.display())))?;
        let _ = log.write_all(&handed.stdout_so_far);
        let _ = log.write_all(&handed.stderr_so_far);
        drop(log);

        let crate::process::HandedOff {
            mut child,
            stdout,
            stderr,
            guard,
            ..
        } = handed;
        let pid = child.id();

        // Copy a pipe into the log until it closes.
        let pump = |mut pipe: Box<dyn tokio::io::AsyncRead + Send + Unpin>| {
            let file = std::fs::OpenOptions::new().append(true).open(&output).ok();
            tokio::spawn(async move {
                let Some(mut file) = file else { return };
                let mut buffer = [0_u8; 8192];
                loop {
                    match pipe.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => {
                            let _ = file.write_all(&buffer[..read]);
                        }
                    }
                }
            })
        };
        let out_task = stdout.map(|pipe| pump(Box::new(pipe)));
        let err_task = stderr.map(|pipe| pump(Box::new(pipe)));

        let exit: Arc<Mutex<Option<Option<i32>>>> = Arc::new(Mutex::new(None));
        let exit_slot = exit.clone();
        let timeout_log = output.clone();
        tokio::spawn(async move {
            let status = if let Some(limit) = max_remaining {
                match tokio::time::timeout(limit, child.wait()).await {
                    Ok(res) => res,
                    Err(_) => {
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                        if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(&timeout_log) {
                            let _ = writeln!(f, "\n[killed: exceeded remaining timeout of {}s]", limit.as_secs());
                        }
                        Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "adopted job timed out"))
                    }
                }
            } else {
                child.wait().await
            };
            // Let the pipes drain so the log is complete when the status flips,
            // but never wait on a grandchild that keeps them open.
            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                if let Some(task) = out_task {
                    let _ = task.await;
                }
                if let Some(task) = err_task {
                    let _ = task.await;
                }
            })
            .await;
            if let Ok(mut slot) = exit_slot.lock() {
                *slot = Some(status.ok().and_then(|s| s.code()));
            }
            // Keep the process-tree handle alive for the whole run.
            drop(guard);
        });

        let mut jobs = self.jobs.lock().map_err(|_| error("job registry poisoned"))?;
        jobs.push(Job {
            id: id.clone(),
            command: command.to_owned(),
            output,
            started: Instant::now(),
            status: JobStatus::Running,
            child: None,
            chat_id: chat_id.to_owned(),
            notified: false,
            pid,
            exit: Some(exit),
        });
        Ok(id)
    }

    /// The last `max_bytes` of a job's output, if it exists.
    pub fn tail_text(&self, id: &str, max_bytes: usize) -> Option<String> {
        let jobs = self.jobs.lock().ok()?;
        let job = jobs.iter().find(|job| job.id == id)?;
        let total = std::fs::metadata(&job.output).map(|m| m.len()).unwrap_or(0);
        job.read_slice(total.saturating_sub(max_bytes as u64), max_bytes).ok()
    }

    /// Install the host's completion handler. Idempotent.
    pub fn on_completion(&self, handler: CompletionHandler) {
        if let Ok(mut slot) = self.completion.lock() {
            *slot = Some(handler);
        }
    }

    /// Hand back the installed sender so a supervisor can be restarted.
    pub fn completion_sender(&self) -> Option<CompletionHandler> {
        self.completion.lock().ok().and_then(|slot| slot.clone())
    }

    /// A one-line completion notice, for any job that just settled.
    ///
    /// Called from `list()` after polling, so every path that observes a job —
    /// a wait, a snapshot, job_list — also delivers the notification. The
    /// `notified` flag stops the same completion being announced twice.
    fn announce_settled(&self, jobs: &mut [Job]) {
        let handler = match self.completion.lock() {
            Ok(slot) => slot.clone(),
            Err(_) => None,
        };
        let Some(handler) = handler else { return };
        for job in jobs.iter_mut() {
            if job.notified || job.status.is_running() {
                continue;
            }
            job.notified = true;
            // A closed receiver means no supervisor is running (headless bench);
            // the completion is still marked notified so it is not re-sent.
            let _ = handler.send((
                job.chat_id.clone(),
                format!(
                    "Background job {} finished: [{}] `{}`. Read it with job_output (use an offset for more).",
                    job.id,
                    job.status.label(),
                    job.command.chars().take(120).collect::<String>()
                ),
            ));
        }
    }

    /// Reap finished jobs only when we are at capacity, oldest first.
    fn make_room(jobs: &mut Vec<Job>) -> Result<()> {
        if jobs.len() < MAX_JOBS {
            return Ok(());
        }
        // Refresh status so a finished job is recognised as finished.
        for job in jobs.iter_mut() {
            job.poll();
        }
        while jobs.len() >= MAX_JOBS {
            let finished = jobs.iter().position(|job| !job.status.is_running());
            match finished {
                Some(index) => {
                    jobs.remove(index);
                }
                None => {
                    return Err(error(format!(
                        "all {MAX_JOBS} job slots are occupied by running processes; \
                         stop one with job_kill before starting another"
                    )))
                }
            }
        }
        Ok(())
    }

    /// Block until any running job settles, or the cap elapses.
    ///
    /// This is the omp-style wait: it does NOT take a timeout the MODEL supplies,
    /// because a caller cannot know how long a build takes. It polls the
    /// registry and returns as soon as something finishes — usually far sooner
    /// than any guess — and reports what is still running if nothing has.
    ///
    /// `cap` is a safety bound, not a prediction. Polling at 250 ms costs
    /// nothing measurable and keeps the implementation free of per-job watcher
    /// tasks.
    pub fn wait_for_change(
        &self,
        since: &[(String, String)],
        cap: Duration,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Vec<JobView>> {
        let deadline = Instant::now() + cap;
        loop {
            let current = self.list();
            // A job that changed state, or disappeared, is worth returning for.
            let changed = current.iter().any(|view| {
                let before = since.iter().find(|(id, _)| *id == view.id);
                match before {
                    Some((_, status)) => *status != view.status,
                    None => true,
                }
            });
            if changed || Instant::now() >= deadline {
                return Ok(current);
            }
            if cancellation.is_some_and(|token| token.is_cancelled()) {
                return Ok(current);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// Poll every job and announce the ones that settled.
    ///
    /// `list()` does this on the pull path, but a *pull* path cannot detect a
    /// completion when nobody is pulling — which is exactly the case once a
    /// turn ends. The job supervisor calls this on a timer so a finish is
    /// noticed with no observer present.
    pub fn tick(&self) {
        if let Ok(mut jobs) = self.jobs.lock() {
            for job in jobs.iter_mut() {
                job.poll();
            }
            self.announce_settled(&mut jobs);
        }
    }

    pub fn list(&self) -> Vec<JobView> {
        // Poll + announce before building the view. `list` is the chokepoint
        // every observer passes through (wait, job_list, wait_for_change), so
        // announcing here means a completion is never missed.
        {
            if let Ok(mut jobs) = self.jobs.lock() {
                for job in jobs.iter_mut() {
                    job.poll();
                }
                self.announce_settled(&mut jobs);
            }
        }
        self.view()
    }

    fn view(&self) -> Vec<JobView> {
        let Ok(mut jobs) = self.jobs.lock() else {
            return Vec::new();
        };
        for job in jobs.iter_mut() {
            job.poll();
        }
        jobs.iter()
            .map(|job| {
                let idle_for = std::fs::metadata(&job.output)
                    .ok()
                    .and_then(|m| {
                        if m.len() == 0 {
                            None
                        } else {
                            m.modified().ok().and_then(|t| t.elapsed().ok())
                        }
                    })
                    .unwrap_or_else(|| job.started.elapsed());
                JobView {
                    id: job.id.clone(),
                    command: job.command.clone(),
                    status: job.status.label(),
                    running_for: job.started.elapsed(),
                    chat_id: job.chat_id.clone(),
                    last_output: job.last_line(),
                    idle_for,
                }
            })
            .collect()
    }

    /// Wait for jobs to settle — a bounded, scoped, informative version of
    /// `wait_for_change`.
    ///
    /// Watches only @chat_id's jobs (all jobs when it is empty), narrowed to
    /// @ids when given. Returns as soon as ANY watched job that was running has
    /// settled, when nothing was running to begin with, on cancellation, or when
    /// @cap elapses. `settled` names the jobs that finished during the wait.
    pub fn wait_for_settled(
        &self,
        chat_id: &str,
        ids: &[String],
        cap: Duration,
        cancellation: Option<&CancellationToken>,
    ) -> WaitReport {
        let watch = |views: Vec<JobView>| -> Vec<JobView> {
            views
                .into_iter()
                .filter(|view| chat_id.is_empty() || view.chat_id == chat_id)
                .filter(|view| ids.is_empty() || ids.iter().any(|id| *id == view.id))
                .collect()
        };
        let deadline = Instant::now() + cap;
        let initial = watch(self.view());
        let running: Vec<String> = initial
            .iter()
            .filter(|view| view.status == "running")
            .map(|view| view.id.clone())
            .collect();
        if running.is_empty() {
            return WaitReport { jobs: initial, settled: Vec::new(), timed_out: false, nothing_running: true };
        }
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let current = watch(self.view());
            let settled: Vec<String> = running
                .iter()
                .filter(|id| {
                    current
                        .iter()
                        .find(|view| view.id == **id)
                        .is_none_or(|view| view.status != "running")
                })
                .cloned()
                .collect();
            let cancelled = cancellation.is_some_and(|token| token.is_cancelled());
            let timed_out = Instant::now() >= deadline;
            if !settled.is_empty() || cancelled || timed_out {
                // Mark the settled jobs as already notified so the background
                // supervisor doesn't inject a duplicate "Background job X
                // finished" notice for a job wait_for_jobs just returned.
                if !settled.is_empty() {
                    if let Ok(mut jobs) = self.jobs.lock() {
                        for job in jobs.iter_mut() {
                            if settled.iter().any(|id| id == &job.id) {
                                job.notified = true;
                            }
                        }
                    }
                }
                return WaitReport {
                    jobs: current,
                    settled,
                    timed_out: timed_out && !cancelled,
                    nothing_running: false,
                };
            }
        }
    }

    /// Read a slice of a job's output, so a long log is readable in pieces.
    pub fn output(&self, id: &str, offset: u64, limit: usize) -> Result<(String, JobStatus, u64)> {
        let mut jobs = self.jobs.lock().map_err(|_| error("job registry poisoned"))?;
        let Some(pos) = jobs.iter().position(|job| job.id == id) else {
            return Err(unknown_job_error(id, &jobs));
        };
        let job = &mut jobs[pos];
        job.poll();
        let text = job.read_slice(offset, limit)?;
        let total = std::fs::metadata(&job.output).map(|m| m.len()).unwrap_or(0);
        Ok((text, job.status, total))
    }

    pub fn kill(&self, id: &str) -> Result<JobStatus> {
        let mut jobs = self.jobs.lock().map_err(|_| error("job registry poisoned"))?;
        let Some(pos) = jobs.iter().position(|job| job.id == id) else {
            return Err(unknown_job_error(id, &jobs));
        };
        let job = &mut jobs[pos];
        job.poll();
        if job.status.is_running() {
            if let Some(pid) = job.pid {
                kill_process_tree_pid(pid);
            }
            job.status = JobStatus::Killed;
            job.notified = true;
        }
        Ok(job.status)
    }

    /// Kill every running background/adopted job belonging to `chat_id` (e.g., when
    /// the user presses Esc / cancels a run). Marks them `notified = true` so a
    /// cancelled bash process cannot fire a ghost wake-up turn afterwards.
    pub fn kill_for_chat(&self, chat_id: &str) -> usize {
        let Ok(mut jobs) = self.jobs.lock() else {
            return 0;
        };
        let mut killed = 0usize;
        for job in jobs.iter_mut() {
            if job.chat_id != chat_id {
                continue;
            }
            job.poll();
            if job.status.is_running() {
                if let Some(pid) = job.pid {
                    kill_process_tree_pid(pid);
                }
                job.status = JobStatus::Killed;
                job.notified = true;
                killed += 1;
            }
        }
        killed
    }

    /// Every log this registry owns, for cleanup at shutdown.
    pub fn log_paths(&self) -> Vec<PathBuf> {
        self.jobs
            .lock()
            .map(|jobs| jobs.iter().map(|job| job.output.clone()).collect())
            .unwrap_or_default()
    }
}

/// Forcefully terminate a background/adopted job and its entire process tree by PID.
fn kill_process_tree_pid(pid: u32) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        let pgid = format!("-{pid}");
        let killed_pg = std::process::Command::new("kill")
            .args(["-9", "--", &pgid])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !killed_pg {
            // Some util-linux / BusyBox `kill` builds reject `--` before `-PGID`.
            let _ = std::process::Command::new("sh")
                .args(["-c", &format!("kill -9 -{pid} 2>/dev/null")])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

impl Job {
    /// The last non-empty line written so far (control characters removed,
    /// capped), for status displays. Reads only the file's tail.
    fn last_line(&self) -> String {
        let total = std::fs::metadata(&self.output).map(|m| m.len()).unwrap_or(0);
        let text = self
            .read_slice(total.saturating_sub(2048), 2048)
            .unwrap_or_default();
        let line = text
            .lines()
            .rev()
            .map(|line| line.trim())
            .find(|line| !line.is_empty())
            .unwrap_or("");
        let clean: String = line.chars().filter(|c| !c.is_control()).collect();
        clean.chars().take(160).collect()
    }

    /// Refresh status from the OS. Cheap: `try_wait` does not block.
    fn poll(&mut self) {
        if !self.status.is_running() {
            return;
        }
        let Some(child) = self.child.as_mut() else {
            // An adopted process reports through its exit cell.
            if let Some(cell) = &self.exit {
                if let Ok(slot) = cell.lock() {
                    if let Some(code) = *slot {
                        self.status = match code {
                            Some(code) => JobStatus::Exited(code),
                            None => JobStatus::Killed,
                        };
                    }
                }
            }
            return;
        };
        match child.try_wait() {
            Ok(Some(exit)) => {
                self.status = match exit.code() {
                    Some(code) => JobStatus::Exited(code),
                    // No code means it died on a signal.
                    None => JobStatus::Killed,
                };
                self.child = None;
            }
            Ok(None) => {}
            Err(_) => {
                self.status = JobStatus::Failed;
                self.child = None;
            }
        }
    }

    fn read_slice(&self, offset: u64, limit: usize) -> Result<String> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = std::fs::File::open(&self.output)
            .map_err(|e| error(format!("reading job output: {e}")))?;
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        if offset >= len {
            return Ok(String::new());
        }
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| error(format!("seeking job output: {e}")))?;
        let take = limit.min((len - offset) as usize);
        let mut buffer = vec![0u8; take];
        let read = file
            .read(&mut buffer)
            .map_err(|e| error(format!("reading job output: {e}")))?;
        buffer.truncate(read);
        Ok(String::from_utf8_lossy(&buffer).into_owned())
    }
}

fn unknown_job_error(id: &str, jobs: &[Job]) -> crate::error::AppError {
    if jobs.is_empty() {
        return error(format!(
            "unknown job: {id}. No jobs are currently tracked in this session (jobs from before an app restart do not persist)."
        ));
    }
    let summary = jobs
        .iter()
        .map(|j| format!("{} ({})", j.id, j.status.label()))
        .collect::<Vec<_>>()
        .join(", ");
    error(format!("unknown job: {id}. Known jobs: {summary}."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry() -> (JobRegistry, tempfile::TempDir) {
        let temp = tempfile::tempdir().unwrap();
        let registry = JobRegistry::new(temp.path().join("jobs")).unwrap();
        (registry, temp)
    }

    fn wait_for_exit(registry: &JobRegistry, id: &str) -> JobStatus {
        for _ in 0..200 {
            std::thread::sleep(Duration::from_millis(25));
            let (_, status, _) = registry.output(id, 0, 10).unwrap();
            if !status.is_running() {
                return status;
            }
        }
        panic!("job {id} did not finish");
    }

    /// A finished job's output is readable, and the exit code is reported.
    #[test]
    fn a_job_runs_and_reports_its_output() {
        let (registry, _temp) = registry();
        let cwd = std::env::temp_dir();
        let id = registry.start("echo job-says-hello", &cwd).unwrap();
        let status = wait_for_exit(&registry, &id);
        assert_eq!(status, JobStatus::Exited(0));

        let (text, _, total) = registry.output(&id, 0, 4096).unwrap();
        assert!(text.contains("job-says-hello"), "{text:?}");
        assert!(total > 0);
    }

    /// A non-zero exit is reported as that code, not as a failure to start.
    #[test]
    fn a_failing_job_reports_its_code() {
        let (registry, _temp) = registry();
        let id = registry.start("exit 7", &std::env::temp_dir()).unwrap();
        assert_eq!(wait_for_exit(&registry, &id), JobStatus::Exited(7));
    }

    /// Output is readable in slices, so a huge log can be paged.
    #[test]
    fn output_can_be_read_from_an_offset() {
        let (registry, _temp) = registry();
        let id = registry
            .start("echo aaaaaaaaaa && echo bbbbbbbbbb", &std::env::temp_dir())
            .unwrap();
        wait_for_exit(&registry, &id);

        let (head, _, _) = registry.output(&id, 0, 5).unwrap();
        assert_eq!(head.len(), 5, "{head:?}");
        let (tail, _, _) = registry.output(&id, 5, 100).unwrap();
        assert!(!tail.is_empty());
        assert_ne!(head, tail);
    }

    /// Starting beyond capacity is refused rather than silently dropping a job.
    #[test]
    fn the_registry_refuses_to_exceed_its_slots() {
        let (registry, _temp) = registry();
        let cwd = std::env::temp_dir();
        let mut ids = Vec::new();
        #[cfg(windows)]
        let sleep_cmd = "ping -n 30 127.0.0.1 >nul";
        #[cfg(not(windows))]
        let sleep_cmd = "sleep 30";
        for _ in 0..MAX_JOBS {
            ids.push(registry.start(sleep_cmd, &cwd).unwrap());
        }
        let refused = registry.start("echo one-too-many", &cwd);
        assert!(
            refused.is_err(),
            "a full registry must refuse instead of leaking a process"
        );
        for id in ids {
            let _ = registry.kill(&id);
        }
    }

    /// A completion reaches the handler even when NOBODY polls.
    ///
    /// The bug this covers: `list()` was the only place that detected a
    /// settled job, so once a turn ended and stopped calling into the
    /// registry, a job finishing afterwards was never noticed at all — no
    /// notification, no wake, nothing.
    #[test]
    fn a_completion_is_announced_without_an_observer() {
        let (registry, _temp) = registry();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        registry.on_completion(tx);
        registry
            .start_for_chat("chat-7", "echo auto-notify", &std::env::temp_dir())
            .unwrap();

        // Exactly what the supervisor's reaper does, with no `list()` anywhere.
        let mut received = None;
        for _ in 0..100 {
            registry.tick();
            if let Ok((chat_id, summary)) = rx.try_recv() {
                received = Some((chat_id, summary));
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        let (chat_id, summary) = received.expect("a settled job must announce itself unpolled");
        assert_eq!(chat_id, "chat-7", "the notice belongs to the chat that started it");
        assert!(summary.contains("finished"), "{summary}");
    }

    /// One completion is announced once, however often the registry ticks.
    #[test]
    fn a_completion_is_announced_only_once() {
        let (registry, _temp) = registry();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        registry.on_completion(tx);
        registry
            .start_for_chat("chat-1", "echo once", &std::env::temp_dir())
            .unwrap();

        let mut count = 0;
        for _ in 0..60 {
            registry.tick();
            while rx.try_recv().is_ok() {
                count += 1;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(count, 1, "a re-notified job would wake the chat repeatedly");
    }

    /// Killing stops the job and says so.
    #[test]
    fn kill_stops_a_running_job() {
        let (registry, _temp) = registry();
        #[cfg(windows)]
        let sleep_cmd = "ping -n 30 127.0.0.1 >nul";
        #[cfg(not(windows))]
        let sleep_cmd = "sleep 30";
        let id = registry
            .start(sleep_cmd, &std::env::temp_dir())
            .unwrap();
        assert_eq!(registry.kill(&id).unwrap(), JobStatus::Killed);
        let (_, status, _) = registry.output(&id, 0, 10).unwrap();
        assert!(!status.is_running());
    }

    /// An unknown id is a clear error, not a panic or an empty string.
    #[test]
    fn an_unknown_job_is_an_error() {
        let (registry, _temp) = registry();
        assert!(registry.output("job-999", 0, 10).is_err());
        assert!(registry.kill("job-999").is_err());
    }

    fn slow_command(marker_file: &str) -> String {
        // Appends ONE line to the marker file, idles ~3s, then prints `finished`.
        #[cfg(windows)]
        {
            format!("Add-Content -Path '{marker_file}' -Value 'ran'; Start-Sleep -Seconds 3; Write-Output 'finished'")
        }
        #[cfg(not(windows))]
        {
            format!("echo ran >> {marker_file}; sleep 3; echo finished")
        }
    }

    /// THE bug: past the foreground threshold the shell tool killed the command
    /// and started a second copy as a job, so the first stretch of work was
    /// wasted and anything non-idempotent ran twice. The live process must be
    /// ADOPTED instead: it runs exactly once, and its output is complete.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_slow_command_is_adopted_not_restarted() {
        let (registry, _temp) = registry();
        let work = tempfile::tempdir().unwrap();
        let command = slow_command("count.txt");

        let run = crate::process::run_shell_with_handoff(
            &command,
            Some(work.path()),
            Duration::from_secs(30),
            CancellationToken::new(),
            crate::process::DEFAULT_PROCESS_OUTPUT_LIMIT,
            crate::sandbox::SandboxPolicy::WorkspaceWrite,
            Duration::from_millis(700),
        )
        .await
        .unwrap();
        let crate::process::ShellRun::HandedOff(handed) = run else {
            panic!("a 3-second command must outlive a 700ms hand-off threshold");
        };
        let id = registry.adopt("chat-1", &command, handed, None).unwrap();

        let mut status = JobStatus::Running;
        for _ in 0..200 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let (_, s, _) = registry.output(&id, 0, 10).unwrap();
            status = s;
            if !status.is_running() {
                break;
            }
        }
        assert_eq!(status, JobStatus::Exited(0), "the adopted process must finish normally");

        let marker = std::fs::read_to_string(work.path().join("count.txt")).unwrap();
        assert_eq!(
            marker.lines().count(),
            1,
            "the command ran more than once — it was restarted, not adopted: {marker:?}"
        );
        let (log, _, _) = registry.output(&id, 0, 4096).unwrap();
        assert!(log.contains("finished"), "output after the hand-off must be captured: {log:?}");
    }

    /// A fast command is NOT handed off: it returns its output as it always did.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_fast_command_finishes_in_the_foreground() {
        let work = tempfile::tempdir().unwrap();
        let run = crate::process::run_shell_with_handoff(
            "echo quick",
            Some(work.path()),
            Duration::from_secs(30),
            CancellationToken::new(),
            crate::process::DEFAULT_PROCESS_OUTPUT_LIMIT,
            crate::sandbox::SandboxPolicy::WorkspaceWrite,
            Duration::from_secs(20),
        )
        .await
        .unwrap();
        match run {
            crate::process::ShellRun::Done(output) => {
                assert!(output.success);
                assert!(output.stdout.contains("quick"), "{:?}", output.stdout);
            }
            crate::process::ShellRun::HandedOff(_) => panic!("a fast command must not be handed off"),
        }
    }

    fn idle_command(label: &str) -> String {
        #[cfg(windows)]
        {
            format!("Write-Output '{label}'; Start-Sleep -Seconds 20")
        }
        #[cfg(not(windows))]
        {
            format!("echo {label}; sleep 20")
        }
    }

    /// A wait only watches the CHAT's own jobs — another chat's long-running
    /// server must not hold this one hostage.
    #[test]
    fn a_wait_ignores_other_chats_jobs() {
        let (registry, _temp) = registry();
        let id = registry
            .start_for_chat("chat-A", &idle_command("a"), &std::env::temp_dir())
            .unwrap();
        let report = registry.wait_for_settled("chat-B", &[], Duration::from_secs(1), None);
        assert!(report.nothing_running, "chat-B has no jobs to wait for");
        assert!(report.jobs.is_empty());
        let _ = registry.kill(&id);
    }

    /// The wait is BOUNDED and says what it is waiting on: elapsed time and the
    /// latest output line, instead of silence.
    #[test]
    fn a_timed_out_wait_reports_progress() {
        let (registry, _temp) = registry();
        let id = registry
            .start_for_chat("chat-A", &idle_command("compiling-crate-7"), &std::env::temp_dir())
            .unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let started = Instant::now();
        let report = registry.wait_for_settled("chat-A", &[], Duration::from_secs(1), None);
        assert!(report.timed_out);
        assert!(started.elapsed() < Duration::from_secs(5), "the wait must honour its bound");
        assert!(report.settled.is_empty());
        let view = report.jobs.iter().find(|v| v.id == id).expect("job in report");
        assert_eq!(view.status, "running");
        assert!(view.last_output.contains("compiling-crate-7"), "{:?}", view.last_output);
        let _ = registry.kill(&id);
    }

    /// A wait returns the moment a watched job finishes — not at the cap.
    #[test]
    fn a_wait_returns_when_a_job_finishes() {
        let (registry, _temp) = registry();
        let id = registry
            .start_for_chat("chat-A", "echo done-fast", &std::env::temp_dir())
            .unwrap();
        let started = Instant::now();
        let report = registry.wait_for_settled("chat-A", &[], Duration::from_secs(30), None);
        assert!(!report.timed_out);
        assert!(report.settled.contains(&id), "{:?}", report.settled);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// `ids` narrows the wait to the jobs the model named.
    #[test]
    fn a_wait_can_target_specific_jobs() {
        let (registry, _temp) = registry();
        let slow = registry
            .start_for_chat("chat-A", &idle_command("slow"), &std::env::temp_dir())
            .unwrap();
        let fast = registry
            .start_for_chat("chat-A", "echo fast", &std::env::temp_dir())
            .unwrap();
        let report = registry.wait_for_settled(
            "chat-A",
            std::slice::from_ref(&fast),
            Duration::from_secs(30),
            None,
        );
        assert!(report.settled.contains(&fast));
        assert!(!report.settled.contains(&slow));
        assert!(report.jobs.iter().all(|v| v.id == fast), "only the named job is reported");
        let _ = registry.kill(&slow);
    }

    /// Cancelling a chat kills every running background job for that chat
    /// without touching other chats' jobs.
    #[test]
    fn kill_for_chat_kills_only_target_chats_jobs() {
        let (registry, _temp) = registry();
        let a = registry
            .start_for_chat("chat-A", &idle_command("chat-a"), &std::env::temp_dir())
            .unwrap();
        let b = registry
            .start_for_chat("chat-B", &idle_command("chat-b"), &std::env::temp_dir())
            .unwrap();

        let killed = registry.kill_for_chat("chat-A");
        assert_eq!(killed, 1);

        let (_, status_a, _) = registry.output(&a, 0, 128).unwrap();
        let (_, status_b, _) = registry.output(&b, 0, 128).unwrap();
        assert_eq!(status_a, JobStatus::Killed);
        assert_eq!(status_b, JobStatus::Running);

        let _ = registry.kill(&b);
    }
}
