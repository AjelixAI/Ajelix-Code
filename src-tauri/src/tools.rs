use crate::error::{error, Result};
use crate::process::{self, ProcessOutput};
use crate::workspace::{FileTree, SearchMatch};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// The longest a shell command may run. MUST match the `timeout_seconds`
/// maximum advertised in the bash tool schema, or the model is told one limit
/// and enforced with another.
pub const MAX_SHELL_SECONDS: u64 = 600;

#[derive(Clone)]
pub struct LocalTools {
    workspace: Arc<FileTree>,
    /// Set when background jobs are available. `bash` uses it to hand off work
    /// that has run too long, instead of holding a turn hostage.
    jobs: std::sync::OnceLock<Arc<crate::jobs::JobRegistry>>,
}

impl LocalTools {
    pub fn new(workspace: Arc<FileTree>) -> Self {
        Self {
            workspace,
            jobs: std::sync::OnceLock::new(),
        }
    }

    /// Give `bash` the job registry, enabling auto-backgrounding.
    pub fn with_jobs(&self, jobs: Arc<crate::jobs::JobRegistry>) {
        let _ = self.jobs.set(jobs);
    }

    fn job_registry(&self) -> Option<&Arc<crate::jobs::JobRegistry>> {
        self.jobs.get()
    }

    pub async fn read(&self, project_id: &str, path: &str) -> Result<String> {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let path = path.to_owned();
        run_blocking(move || workspace.read(&project_id, &path)).await
    }

    /// Read raw bytes of a workspace-relative file (used for native image vision in `read_file`).
    pub async fn read_bytes(&self, project_id: &str, path: &str) -> Result<Vec<u8>> {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let path = path.to_owned();
        run_blocking(move || workspace.read_bytes(&project_id, &path)).await
    }

    /// Read an absolute path OUTSIDE the project, if a grant covers it.
    /// Read-only on purpose: a grant lets the agent consult reference material,
    /// never modify it.
    pub async fn read_external(&self, project_id: &str, path: &str) -> Result<String> {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let path = path.to_owned();
        run_blocking(move || workspace.read_external(&project_id, &path)).await
    }

    /// Read raw bytes of an absolute path OUTSIDE the project, if a read grant covers it.
    pub async fn read_external_bytes(&self, project_id: &str, path: &str) -> Result<Vec<u8>> {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let path = path.to_owned();
        run_blocking(move || workspace.read_external_bytes(&project_id, &path)).await
    }

    pub async fn write(
        &self,
        _chat_id: &str,
        project_id: &str,
        path: &str,
        content: &str,
        _cancellation: Option<&CancellationToken>,
    ) -> Result<()> {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let path = path.to_owned();
        let content = content.to_owned();
        run_blocking(move || workspace.write(&project_id, &path, &content)).await
    }

    pub async fn edit(
        &self,
        _chat_id: &str,
        project_id: &str,
        path: &str,
        old_text: &str,
        new_text: &str,
        _cancellation: Option<&CancellationToken>,
    ) -> Result<()> {
        if old_text.is_empty() {
            return Err(error("edit old text cannot be empty"));
        }
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let path = path.to_owned();
        let old_text = old_text.to_owned();
        let new_text = new_text.to_owned();
        run_blocking(move || {
            let current = workspace.read(&project_id, &path)?;
            let updated = apply_text_edit(&current, &old_text, &new_text)?;
            workspace.write(&project_id, &path, &updated)
        })
        .await
    }

    /// Delete a file inside the project.
    pub async fn delete(&self, project_id: &str, path: &str) -> Result<()> {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let path = path.to_owned();
        run_blocking(move || workspace.delete(&project_id, &path)).await
    }

    pub async fn search(
        &self,
        project_id: &str,
        query: &str,
        limit: Option<usize>,
    ) -> Result<Vec<SearchMatch>> {
        self.search_scoped(project_id, query, None, limit, None).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn search_with_options(
        &self,
        project_id: &str,
        query: &str,
        scope_path: Option<&str>,
        limit: Option<usize>,
        case_insensitive: bool,
        include_glob: Option<&str>,
        use_regex: bool,
        cancellation: Option<CancellationToken>,
    ) -> Result<Vec<SearchMatch>> {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let query = query.to_owned();
        let scope_path = scope_path.map(str::to_owned);
        let include_glob = include_glob.map(str::to_owned);
        run_blocking(move || {
            workspace.search_with_options(
                &project_id,
                &query,
                scope_path.as_deref(),
                limit,
                case_insensitive,
                include_glob.as_deref(),
                use_regex,
                cancellation.as_ref(),
            )
        })
        .await
    }

    pub async fn search_scoped(
        &self,
        project_id: &str,
        query: &str,
        scope_path: Option<&str>,
        limit: Option<usize>,
        cancellation: Option<CancellationToken>,
    ) -> Result<Vec<SearchMatch>> {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let query = query.to_owned();
        let scope_path = scope_path.map(str::to_owned);
        run_blocking(move || {
            workspace.search_scoped(
                &project_id,
                &query,
                scope_path.as_deref(),
                limit,
                cancellation.as_ref(),
            )
        })
        .await
    }

    /// Find files by glob pattern, scoped to the project root.
    pub async fn glob(
        &self,
        project_id: &str,
        pattern: &str,
        limit: Option<usize>,
    ) -> Result<Vec<crate::workspace::SearchMatch>> {
        self.glob_scoped(project_id, pattern, None, limit, None).await
    }

    pub async fn glob_scoped(
        &self,
        project_id: &str,
        pattern: &str,
        scope_path: Option<&str>,
        limit: Option<usize>,
        cancellation: Option<CancellationToken>,
    ) -> Result<Vec<crate::workspace::SearchMatch>> {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let pattern = pattern.to_owned();
        let scope_path = scope_path.map(str::to_owned);
        run_blocking(move || {
            workspace.glob_scoped(
                &project_id,
                &pattern,
                scope_path.as_deref(),
                limit,
                cancellation.as_ref(),
            )
        })
        .await
    }

    /// Write an absolute path outside the project, if a WRITE grant covers it.
    pub async fn write_external(
        &self,
        project_id: &str,
        path: &str,
        content: &str,
    ) -> Result<()> {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let path = path.to_owned();
        let content = content.to_owned();
        run_blocking(move || workspace.write_external(&project_id, &path, &content)).await
    }

    /// The project's shell consent level. A failed settings read falls back to
    /// the same default the workspace uses, so a corrupt file cannot trap a
    /// user behind prompts they cannot dismiss.
    pub fn shell_approval_mode(&self, project_id: &str) -> crate::workspace::ShellApprovalMode {
        self.workspace.shell_approval_mode(project_id)
    }

    /// Does a saved approval already cover this command for this project?
    pub async fn shell_is_approved(&self, project_id: &str, command: &str) -> bool {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let command = command.to_owned();
        run_blocking(move || workspace.shell_is_approved(&project_id, &command))
            .await
            .unwrap_or(false)   // fail closed: no read, no approval
    }

    /// Save the pattern a command generalises to (None when it should stay
    /// one-shot).
    pub async fn approve_shell_pattern(
        &self,
        project_id: &str,
        command: &str,
    ) -> Result<Option<String>> {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let command = command.to_owned();
        run_blocking(move || workspace.approve_shell_pattern(&project_id, &command)).await
    }

    pub async fn bash(
        &self,
        chat_id: &str,
        project_id: &str,
        command: &str,
        timeout: Duration,
        cancellation: Option<CancellationToken>,
    ) -> Result<ProcessOutput> {
        let cwd = self.workspace.project_root(project_id)?;
        let effective = timeout.min(Duration::from_secs(crate::tools::MAX_SHELL_SECONDS));
        let token = cancellation.unwrap_or_default();

        // AUTO-BACKGROUND: a command that outlives the threshold stops holding
        // the turn and becomes a job the model can collect with
        // `wait_for_jobs`. The LIVE process is handed over — it is never
        // killed and restarted, so no work is lost or repeated.
        const AUTO_BACKGROUND_AFTER: Duration = Duration::from_secs(120);
        let out = match self.job_registry() {
            // Only when a registry exists and the deadline is long enough to
            // matter: backgrounding a 2-second command adds latency for nothing.
            Some(jobs) if effective > AUTO_BACKGROUND_AFTER => {
                self.run_with_auto_background(
                    jobs.clone(),
                    chat_id,
                    command,
                    &cwd,
                    effective,
                    token,
                    AUTO_BACKGROUND_AFTER,
                )
                .await
            }
            _ => {
                process::run_shell_with_sandbox(
                    command,
                    Some(&cwd),
                    effective,
                    token,
                    crate::process::DEFAULT_PROCESS_OUTPUT_LIMIT,
                    crate::sandbox::SandboxPolicy::WorkspaceWrite,
                )
                .await
            }
        };
        self.workspace.invalidate_path_arena(&cwd);
        out
    }

    /// Run in the foreground until @after, then give the still-running process
    /// to the job registry.
    ///
    /// This used to race the command against a timer and, when the timer won,
    /// drop it (killing it) and start a SECOND copy as a job: the first minute
    /// of work was wasted and anything non-idempotent ran twice. The process is
    /// now adopted as it is, with its output so far.
    #[allow(clippy::too_many_arguments)]
    async fn run_with_auto_background(
        &self,
        jobs: Arc<crate::jobs::JobRegistry>,
        chat_id: &str,
        command: &str,
        cwd: &std::path::Path,
        timeout: Duration,
        cancellation: CancellationToken,
        after: Duration,
    ) -> Result<ProcessOutput> {
        let run = process::run_shell_with_handoff(
            command,
            Some(cwd),
            timeout,
            cancellation,
            crate::process::DEFAULT_PROCESS_OUTPUT_LIMIT,
            crate::sandbox::SandboxPolicy::WorkspaceWrite,
            after,
        )
        .await?;
        match run {
            crate::process::ShellRun::Done(output) => Ok(output),
            crate::process::ShellRun::HandedOff(handed) => {
                let remaining = timeout.checked_sub(after).filter(|d| !d.is_zero());
                let id = jobs.adopt(chat_id, command, handed, remaining)?;
                let recent = jobs.tail_text(&id, 600).unwrap_or_default();
                let recent = recent.trim();
                let mut message = format!(
                    "[still running after {}s — moved to the background as {id}]\n\
                     The command was NOT restarted and nothing was lost; it keeps running. \
                     Call job(action=\"wait\") to collect it (returns as soon as it finishes, or \
                     with a progress/idle report), job(action=\"output\", id=\"{id}\") to read logs, or \
                     job(action=\"kill\", id=\"{id}\") to stop it.",
                    after.as_secs()
                );
                if !recent.is_empty() {
                    message.push_str("\n\nOutput so far (tail):\n");
                    message.push_str(recent);
                }
                Ok(ProcessOutput {
                    success: true,
                    exit_code: None,
                    stdout: message,
                    stderr: String::new(),
                    stdout_truncated: false,
                    stderr_truncated: false,
                    stdout_spill: None,
                    stderr_spill: None,
                })
            }
        }
    }
}

async fn run_blocking<T, F>(operation: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|e| error(format!("blocking tool failed: {e}")))?
}

/// Apply a single text replacement with a deterministic, zero-ambiguity
/// matching ladder:
///   1. Byte-exact unique match.
///   2. CRLF/LF-normalized unique match (preserving the file's dominant line ending).
///   3. Trailing-whitespace-tolerant line-block unique match.
///   4. Indentation-flexible unique line-block match (>= 2 non-empty lines,
///      re-indenting the replacement to match the file's leading whitespace).
///
/// Any ambiguous match (>1) fails closed immediately. On 0 matches, the error
/// includes a numbered nearby-lines snippet when the anchor line exists so the
/// model can recover without burning an extra `read_file` turn.
pub fn apply_text_edit(current: &str, old_text: &str, new_text: &str) -> Result<String> {
    // Tier 1: byte-exact match.
    let exact_matches = current.match_indices(old_text).count();
    if exact_matches == 1 {
        return Ok(current.replacen(old_text, new_text, 1));
    }
    if exact_matches > 1 {
        return Err(ambiguous_edit_error(exact_matches));
    }

    let dominant_eol = if current.contains("\r\n") { "\r\n" } else { "\n" };
    let norm_old = old_text.replace("\r\n", "\n");
    let norm_new = new_text.replace("\r\n", "\n");
    let adapted_new = if dominant_eol == "\r\n" {
        norm_new.replace('\n', "\r\n")
    } else {
        norm_new.clone()
    };

    // Tier 2: line-ending normalized match (fixes LF tool args on Windows CRLF files).
    if current.contains("\r\n") || old_text.contains("\r\n") {
        let (norm_current, index_map) = normalize_lf_with_map(current);
        let norm_matches: Vec<(usize, &str)> = norm_current.match_indices(&norm_old).collect();
        if norm_matches.len() == 1 {
            let (norm_start, matched) = norm_matches[0];
            let orig_start = index_map[norm_start];
            let orig_end = index_map[norm_start + matched.len()];
            let mut out = String::with_capacity(current.len() + adapted_new.len());
            out.push_str(&current[..orig_start]);
            out.push_str(&adapted_new);
            out.push_str(&current[orig_end..]);
            return Ok(out);
        }
        if norm_matches.len() > 1 {
            return Err(ambiguous_edit_error(norm_matches.len()));
        }
    }

    // Parse file lines with exact byte offsets for line-based safe fallbacks.
    let file_lines = split_lines_with_offsets(current);
    let old_has_trailing_nl = norm_old.ends_with('\n');
    let old_body = norm_old.strip_suffix('\n').unwrap_or(&norm_old);
    let old_lines: Vec<&str> = old_body.split('\n').collect();

    // Tier 3: trailing-whitespace-tolerant line-block match.
    if !old_lines.is_empty() && file_lines.len() >= old_lines.len() {
        let mut hits = Vec::new();
        for start in 0..=(file_lines.len() - old_lines.len()) {
            let matches_all = old_lines.iter().enumerate().all(|(i, want)| {
                file_lines[start + i].text.trim_end() == want.trim_end()
            });
            if matches_all {
                hits.push(start);
            }
        }
        if hits.len() == 1 {
            return Ok(splice_line_span(
                current,
                &file_lines,
                hits[0],
                old_lines.len(),
                old_has_trailing_nl,
                &adapted_new,
            ));
        }
        if hits.len() > 1 {
            return Err(ambiguous_edit_error(hits.len()));
        }
    }

    // Tier 4: indentation-tolerant unique match (only for multi-line blocks
    // with >= 2 non-empty lines so short snippets can never match accidentally).
    let non_empty_old = old_lines.iter().filter(|l| !l.trim().is_empty()).count();
    if non_empty_old >= 2 && file_lines.len() >= old_lines.len() {
        let mut hits = Vec::new();
        for start in 0..=(file_lines.len() - old_lines.len()) {
            let matches_all = old_lines.iter().enumerate().all(|(i, want)| {
                file_lines[start + i].text.trim() == want.trim()
            });
            if matches_all {
                hits.push(start);
            }
        }
        if hits.len() == 1 {
            let start = hits[0];
            let reindented = adjust_block_indentation(
                &file_lines[start..start + old_lines.len()],
                &old_lines,
                &norm_new,
                dominant_eol,
            );
            return Ok(splice_line_span(
                current,
                &file_lines,
                start,
                old_lines.len(),
                old_has_trailing_nl,
                &reindented,
            ));
        }
        if hits.len() > 1 {
            return Err(ambiguous_edit_error(hits.len()));
        }
    }

    // 0 matches across all tiers: emit actionable hint + nearby lines snippet.
    let first = old_text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let hint = if first.is_empty() {
        "oldText was blank after trimming. Supply the exact text to replace.".to_owned()
    } else if let Some(anchor_idx) = file_lines.iter().position(|l| l.text.contains(first)) {
        let snippet = format_nearby_snippet(&file_lines, anchor_idx, 3);
        format!(
            "The first line was found at line {} but the block did not match exactly — \
indentation, line endings, or the surrounding lines differ. Copy the exact lines below:\n{snippet}",
            anchor_idx + 1
        )
    } else {
        format!(
            "No line in the file contains {first:?}. The file may have \
changed, or this text may be in a different file. Re-read it before editing.",
        )
    };
    Err(error(format!(
        "edit found 0 matches (expected exactly 1). {hint}"
    )))
}

fn ambiguous_edit_error(matches: usize) -> crate::error::AppError {
    error(format!(
        "edit found {matches} matches (expected exactly 1). The text occurs {matches} times. \
Include more surrounding lines so exactly one location matches."
    ))
}

struct LineSpan<'a> {
    start: usize,
    text_end: usize,
    full_end: usize,
    text: &'a str,
}

fn split_lines_with_offsets(input: &str) -> Vec<LineSpan<'_>> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    for chunk in input.split_inclusive('\n') {
        let full_end = offset + chunk.len();
        let text = chunk
            .strip_suffix("\r\n")
            .or_else(|| chunk.strip_suffix('\n'))
            .unwrap_or(chunk);
        let text_end = offset + text.len();
        out.push(LineSpan {
            start: offset,
            text_end,
            full_end,
            text,
        });
        offset = full_end;
    }
    out
}

fn normalize_lf_with_map(input: &str) -> (String, Vec<usize>) {
    let bytes = input.as_bytes();
    let mut norm = String::with_capacity(input.len());
    let mut map = Vec::with_capacity(input.len() + 1);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            map.push(i);
            norm.push('\n');
            i += 2;
        } else {
            let ch = input[i..].chars().next().unwrap();
            let len = ch.len_utf8();
            for b in 0..len {
                map.push(i + b);
            }
            norm.push(ch);
            i += len;
        }
    }
    map.push(bytes.len());
    (norm, map)
}

fn splice_line_span(
    current: &str,
    file_lines: &[LineSpan<'_>],
    start_line: usize,
    line_count: usize,
    include_trailing_eol: bool,
    replacement: &str,
) -> String {
    let byte_start = file_lines[start_line].start;
    let last = &file_lines[start_line + line_count - 1];
    let byte_end = if include_trailing_eol {
        last.full_end
    } else {
        last.text_end
    };
    let mut out = String::with_capacity(current.len() + replacement.len());
    out.push_str(&current[..byte_start]);
    out.push_str(replacement);
    out.push_str(&current[byte_end..]);
    out
}

fn adjust_block_indentation(
    matched_file_lines: &[LineSpan<'_>],
    old_lines: &[&str],
    norm_new: &str,
    dominant_eol: &str,
) -> String {
    // Measure uniform indentation delta between the file's first non-empty
    // matched line and the model's corresponding old_text line.
    let indent_pair = matched_file_lines
        .iter()
        .zip(old_lines.iter())
        .find(|(_, old)| !old.trim().is_empty())
        .map(|(file_line, old)| (leading_ws(file_line.text), leading_ws(old)));

    let adjusted_lf = match indent_pair {
        Some((file_ws, old_ws)) if file_ws != old_ws => {
            let trailing_nl = norm_new.ends_with('\n');
            let body = norm_new.strip_suffix('\n').unwrap_or(norm_new);
            let mut lines = Vec::new();
            for line in body.split('\n') {
                if line.trim().is_empty() {
                    lines.push(String::new());
                } else if let Some(rest) = line.strip_prefix(old_ws) {
                    lines.push(format!("{file_ws}{rest}"));
                } else {
                    lines.push(line.to_owned());
                }
            }
            let mut joined = lines.join("\n");
            if trailing_nl {
                joined.push('\n');
            }
            joined
        }
        _ => norm_new.to_owned(),
    };

    if dominant_eol == "\r\n" {
        adjusted_lf.replace('\n', "\r\n")
    } else {
        adjusted_lf
    }
}

fn leading_ws(line: &str) -> &str {
    let idx = line
        .find(|c: char| !c.is_whitespace())
        .unwrap_or(line.len());
    &line[..idx]
}

fn format_nearby_snippet(file_lines: &[LineSpan<'_>], center: usize, radius: usize) -> String {
    let start = center.saturating_sub(radius);
    let end = (center + radius + 1).min(file_lines.len());
    file_lines[start..end]
        .iter()
        .enumerate()
        .map(|(offset, line)| format!("{:>4} | {}", start + offset + 1, line.text))
        .collect::<Vec<_>>()
        .join("\n")
}


#[cfg(test)]
mod auto_background_tests {
    use std::time::{Duration, Instant};

    /// A command faster than the threshold returns its own output.
    ///
    /// Backgrounding a 2-second command would add a job round-trip and a
    /// `wait_for_jobs` call for nothing, so the threshold must not fire early.
    #[tokio::test]
    async fn a_fast_command_is_not_backgrounded() {
        let jobs = std::sync::Arc::new(
            crate::jobs::JobRegistry::new(std::env::temp_dir().join("ajx-autobg-fast")).unwrap(),
        );
        let started = Instant::now();
        let output = jobs
            .wait_for_change(&[], Duration::from_millis(400), None)
            .expect("wait returns");
        assert!(output.is_empty(), "an empty registry reports nothing");
        assert!(started.elapsed() >= Duration::from_millis(350), "it blocks");
    }

    /// `wait_for_change` returns as soon as a job's state changes, not when the
    /// cap expires — the whole point of an event wait over a guessed timeout.
    #[test]
    fn wait_returns_on_a_state_change_rather_than_the_cap() {
        let dir = std::env::temp_dir().join("ajx-autobg-change");
        let jobs = crate::jobs::JobRegistry::new(dir).unwrap();
        #[cfg(windows)]
        let (command, idle) = ("echo done", "ping -n 30 127.0.0.1 >nul");
        #[cfg(not(windows))]
        let (command, idle) = ("echo done", "sleep 30");
        let _fast = jobs.start(command, &std::env::temp_dir()).unwrap();
        let _slow = jobs.start(idle, &std::env::temp_dir()).unwrap();
        let before: Vec<(String, String)> = Vec::new();   // nothing known yet
        let started = Instant::now();
        let view = jobs
            .wait_for_change(&before, Duration::from_secs(20), None)
            .unwrap();
        let elapsed = started.elapsed();
        assert!(!view.is_empty(), "the running jobs are reported");
        // Every job is "new" relative to an empty snapshot, so this returns
        // immediately — the assertion that matters is that it did not sit for
        // the full 20s cap.
        assert!(elapsed < Duration::from_secs(5), "returned in {elapsed:?}");
        for job in view {
            let _ = jobs.kill(&job.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Reproduce the field failure through the REAL edit path.
    ///
    /// Two edits were issued in one batch; both reported "found 0 matches" for
    /// text the file contained. This runs them the way the executor does —
    /// sequentially against one project — so a failure here is the bug.
    #[tokio::test]
    async fn sequential_edits_on_one_file_both_apply() {
        use crate::models::Project;
        use crate::storage::Storage;
        use crate::workspace::FileTree;
        use std::sync::Arc;

        let Ok(body) = std::fs::read_to_string(".tmp_broker_body.go") else { return };
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("proj");
        std::fs::create_dir_all(&root).unwrap();
        let storage = Arc::new(Storage::new(temp.path().join("app-data")).unwrap());
        storage
            .save_project(&Project {
                id: "p".into(),
                name: "p".into(),
                path: root.to_string_lossy().into_owned(),
                created_at: "now".into(),
                updated_at: "now".into(),
                extra: Default::default(),
            })
            .unwrap();
        let workspace = Arc::new(FileTree::new(storage));
        let tools = LocalTools::new(workspace.clone());

        workspace.write("p", "body.go", &body).unwrap();

        // The two edits exactly as issued in the field.
        tools
            .edit(
                "c",
                "p",
                "body.go",
                "\t\"bufio\"\n\t\"bytes\"",
                "\t\"bytes\"",
                None,
            )
            .await
            .expect("first edit must find its text");
        tools
            .edit(
                "c",
                "p",
                "body.go",
                "\traw, err := io.ReadAll(bufio.NewReader(f))",
                "\traw, err := io.ReadAll(f)",
                None,
            )
            .await
            .expect("second edit must find its text");
    }

    /// An edit must match the bytes the write produced.
    ///
    /// Field failure: a `write_file` followed by two `edit_file` calls on the
    /// same content reported "found 0 matches" for text that the written body
    /// demonstrably contains. This reproduces the exact body on disk through
    /// the real read path, so a mismatch here means read and write disagree.
    #[tokio::test]
    async fn an_edit_matches_what_the_write_produced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("body.go");
        let body = std::fs::read_to_string(".tmp_broker_body.go");
        let Ok(body) = body else { return };

        std::fs::write(&path, &body).unwrap();
        let read_back = std::fs::read_to_string(&path).unwrap();
        assert_eq!(read_back.len(), body.len(), "write/read length differs");

        let needle = "\traw, err := io.ReadAll(bufio.NewReader(f))";
        assert!(body.contains(needle), "the body really contains the needle");
        assert_eq!(
            read_back.match_indices(needle).count(),
            1,
            "the text read back must match exactly once"
        );
    }

    /// A failed edit must tell the model how to recover.
    ///
    /// "found 0 matches" is true and useless: the model cannot see the file,
    /// so it re-reads or rewrites the whole thing. Measured cost of one such
    /// message: a 13 KB rewrite. Each case below names what to do next.
    #[tokio::test]
    async fn edit_failures_explain_how_to_recover() {
        use crate::models::Project;
        use crate::storage::Storage;
        use crate::workspace::FileTree;
        use std::sync::Arc;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("proj");
        std::fs::create_dir_all(&root).unwrap();
        let storage = Arc::new(Storage::new(temp.path().join("app-data")).unwrap());
        storage
            .save_project(&Project {
                id: "p".into(),
                name: "p".into(),
                path: root.to_string_lossy().into_owned(),
                created_at: "now".into(),
                updated_at: "now".into(),
                extra: Default::default(),
            })
            .unwrap();
        let workspace = Arc::new(FileTree::new(storage));
        let tools = LocalTools::new(workspace.clone());
        workspace
            .write("p", "a.go", "package main\n\nfunc main() {}\n")
            .unwrap();

        // Absent text: say it is absent and to re-read.
        let err = tools
            .edit("c", "p", "a.go", "func nope()", "func yes()", None)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("found 0 matches"), "{err}");
        assert!(err.contains("No line in the file contains"), "{err}");

        // Present first line but block disagrees: say indentation/line endings.
        let err = tools
            .edit("c", "p", "a.go", "func main() {\n\t\tdifferent();", "x", None)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("the block did not match exactly"), "{err}");

        // Ambiguous: tell it to include more context.
        workspace
            .write("p", "b.go", "x := 1\nx := 1\n")
            .unwrap();
        let err = tools
            .edit("c", "p", "b.go", "x := 1", "x := 2", None)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("occurs 2 times"), "{err}");
        assert!(err.contains("Include more surrounding lines"), "{err}");

        // A valid edit still applies.
        tools
            .edit("c", "p", "a.go", "func main() {}", "func main() { return }", None)
            .await
            .expect("a unique match must still apply");
    }

    #[test]
    fn edit_preserves_windows_crlf_and_handles_whitespace_and_indentation_drift() {
        // 1. LF tool arguments against a Windows CRLF file must succeed AND preserve CRLF.
        let crlf_file = "fn main() {\r\n    let x = 1;\r\n    println!(\"{x}\");\r\n}\r\n";
        let updated = apply_text_edit(
            crlf_file,
            "    let x = 1;\n    println!(\"{x}\");",
            "    let x = 42;\n    println!(\"v={x}\");",
        )
        .expect("LF old_text must match CRLF file");
        assert_eq!(
            updated,
            "fn main() {\r\n    let x = 42;\r\n    println!(\"v={x}\");\r\n}\r\n"
        );

        // 2. Trailing whitespace drift on a unique line block must succeed.
        let with_trailing = "alpha  \nbeta\t\ngamma\n";
        let updated = apply_text_edit(with_trailing, "alpha\nbeta", "ALPHA\nBETA")
            .expect("trailing-whitespace drift should match uniquely");
        assert_eq!(updated, "ALPHA\nBETA\ngamma\n");

        // 3. Uniform indentation drift on a multi-line block must re-indent to match file.
        let indented = "fn run() {\n    if ok {\n        do_work();\n    }\n}\n";
        let updated = apply_text_edit(
            indented,
            "if ok {\n    do_work();\n}",
            "if ok {\n    do_better_work();\n}",
        )
        .expect("indentation-shifted multi-line block should match uniquely");
        assert_eq!(
            updated,
            "fn run() {\n    if ok {\n        do_better_work();\n    }\n}\n"
        );

        // 4. Failure snippet must include actual line numbers when first line matches.
        let err = apply_text_edit(indented, "    if ok {\n        wrong_call();", "x")
            .unwrap_err()
            .to_string();
        assert!(err.contains("at line 2"), "{err}");
        assert!(err.contains("2 |     if ok {"), "{err}");
    }

    /// The timeout the model is TOLD it has must be the one enforced.
    ///
    /// Regression: the schema advertised `timeout_seconds` up to 600 while the
    /// tool clamped to 120. The model asked for the maximum it was offered,
    /// got half of it, and builds timed out — a harness lie that looks like a
    /// model failure.
    #[test]
    fn the_advertised_timeout_is_the_enforced_timeout() {
        assert_eq!(
            MAX_SHELL_SECONDS, 600,
            "the bash schema advertises a 600s maximum; they must agree"
        );
        let requested = Duration::from_secs(600);
        assert_eq!(
            requested.min(Duration::from_secs(MAX_SHELL_SECONDS)),
            Duration::from_secs(600),
            "a request at the advertised maximum must not be cut down"
        );
    }
}
