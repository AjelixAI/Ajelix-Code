//! Background cron scheduler for AjelixCode Playbooks.
//!
//! Runs while AjelixCode is open:
//! - Event-driven deadline loop: reloads playbooks from disk only when notified
//!   of mutations, sleeps indefinitely when no playbooks are scheduled (0 CPU /
//!   0 disk I/O), and wakes at `min(earliest_next - now, 60s)` so laptop sleep
//!   and DST transitions are handled accurately across Windows, macOS, and Linux.
//! - Supports `agent` (AI playbook) and `script` (local pre-check executed via
//!   AjelixCode's hardened cross-platform `process::run_shell_with_sandbox` with
//!   PATH hydration, secret scrubbing, bounded output, and full process-tree
//!   teardown on timeout/cancellation).
//! - Exposes a `notify_user` tool to scheduled AI runs so `notifyPolicy: on_significant`
//!   alerts the user ONLY when something genuinely matters.
//! - Supports live per-playbook cancellation and clean app-exit shutdown.
//! - Stores isolated run history in `workspaces/default/playbooks/<id>.runs.jsonl`
//!   without polluting the main chat sidebar.

use crate::engine_host::EngineHost;
use crate::error::{error, Result};
use crate::models::{Playbook, PlaybookRunRecord};
use crate::products::ProductStore;
use crate::storage::Storage;
use crate::workspace::FileTree;
use ajelix_agent::tools::{AgentTool, ToolExecutionContext, ToolResult};
use ajelix_agent::CancellationToken;
use async_trait::async_trait;
use chrono::{DateTime, Local, Utc};
use croner::Cron;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::sync::{Notify, Semaphore};
use uuid::Uuid;

const MAX_CONCURRENT_SCHEDULED_RUNS: usize = 3;
/// Grace window beyond a scheduled tick before it is considered "missed" (e.g. laptop sleep).
const MISSED_GRACE_SECONDS: i64 = 90;
/// Cap deadline sleep so wall-clock jumps (laptop sleep/wake, DST) are noticed promptly.
const MAX_DEADLINE_SLEEP_SECONDS: u64 = 60;

/// Validate a 5-field cron expression and return the next local execution time
/// formatted as RFC-3339 (for live preview in the Playbooks UI).
pub fn validate_cron_next(expr: &str) -> Result<String> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Err(error("Cron expression cannot be empty."));
    }
    let cron = Cron::new(trimmed)
        .parse()
        .map_err(|e| error(format!("Invalid cron expression: {e}")))?;
    let next = cron
        .find_next_occurrence(&Local::now(), false)
        .map_err(|e| error(format!("Could not compute next run time: {e}")))?;
    Ok(next.to_rfc3339())
}

struct ScheduledEntry {
    cron_expr: String,
    cron: Cron,
    next_due: DateTime<Local>,
    run_on_missed: bool,
}

#[derive(Clone)]
pub struct PlaybookScheduler {
    products: Arc<ProductStore>,
    engine: Arc<EngineHost>,
    storage: Arc<Storage>,
    workspace: Arc<FileTree>,
    in_flight: Arc<Mutex<HashMap<String, CancellationToken>>>,
    concurrency: Arc<Semaphore>,
    wake: Arc<Notify>,
    shutdown: CancellationToken,
}

impl PlaybookScheduler {
    pub fn new(
        products: Arc<ProductStore>,
        engine: Arc<EngineHost>,
        storage: Arc<Storage>,
        workspace: Arc<FileTree>,
    ) -> Self {
        Self {
            products,
            engine,
            storage,
            workspace,
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            concurrency: Arc::new(Semaphore::new(MAX_CONCURRENT_SCHEDULED_RUNS)),
            wake: Arc::new(Notify::new()),
            shutdown: CancellationToken::new(),
        }
    }

    /// Wake the scheduler loop immediately after a playbook is saved/deleted.
    pub fn notify_changed(&self) {
        self.wake.notify_one();
    }

    /// Start the background Tokio scheduler loop.
    pub fn start(&self, app: AppHandle) {
        let scheduler = self.clone();
        tauri::async_runtime::spawn(async move {
            scheduler.run_loop(app).await;
        });
    }

    /// Cancel an active background run for a specific playbook.
    pub fn cancel_run(&self, playbook_id: &str) -> bool {
        let guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(token) = guard.get(playbook_id) {
            token.cancel();
            return true;
        }
        false
    }

    /// Cancel the scheduler loop and every active background playbook run (used on app exit).
    pub fn cancel_all(&self) {
        self.shutdown.cancel();
        let guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        for token in guard.values() {
            token.cancel();
        }
    }

    /// True if any background playbook run is currently executing.
    pub fn has_active_runs(&self) -> bool {
        !self
            .in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    async fn run_loop(self, app: AppHandle) {
        let mut schedule_state: HashMap<String, ScheduledEntry> = HashMap::new();
        let mut dirty = true;

        loop {
            if self.shutdown.is_cancelled() {
                break;
            }

            let now = Local::now();

            // Event-driven reload: only read playbooks from disk on startup or
            // when a schedule/playbook mutation called `notify_changed()`.
            if dirty {
                dirty = false;
                let playbooks = self.products.playbooks().unwrap_or_default();
                let mut active_ids = HashSet::new();

                for pb in playbooks {
                    let Some(sched) = pb.schedule.as_ref().filter(|s| s.enabled) else {
                        continue;
                    };
                    let cron_expr = sched.cron.trim().to_owned();
                    let Ok(cron) = Cron::new(&cron_expr).parse() else {
                        continue;
                    };
                    active_ids.insert(pb.id.clone());

                    match schedule_state.get_mut(&pb.id) {
                        Some(entry) => {
                            entry.run_on_missed = sched.run_on_missed;
                            if entry.cron_expr != cron_expr {
                                let next_due = cron
                                    .find_next_occurrence(&now, false)
                                    .unwrap_or(now + chrono::Duration::minutes(1));
                                entry.cron_expr = cron_expr;
                                entry.cron = cron;
                                entry.next_due = next_due;
                            }
                        }
                        None => {
                            let anchor = if sched.run_on_missed {
                                sched
                                    .last_run_at
                                    .as_deref()
                                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                                    .map(|dt| dt.with_timezone(&Local))
                                    .unwrap_or(now)
                            } else {
                                now
                            };
                            let next_due = cron
                                .find_next_occurrence(&anchor, false)
                                .unwrap_or(now + chrono::Duration::minutes(1));
                            schedule_state.insert(
                                pb.id.clone(),
                                ScheduledEntry {
                                    cron_expr,
                                    cron,
                                    next_due,
                                    run_on_missed: sched.run_on_missed,
                                },
                            );
                        }
                    }
                }

                schedule_state.retain(|id, _| active_ids.contains(id));
            }

            // Fire any due playbooks and compute the earliest upcoming deadline.
            let mut due_ids: Vec<String> = Vec::new();
            let mut earliest_due: Option<DateTime<Local>> = None;

            for (id, entry) in schedule_state.iter_mut() {
                if now >= entry.next_due {
                    let late_by = now.signed_duration_since(entry.next_due);
                    // Advance immediately to the next future slot (coalescing
                    // any missed slots into at most 1 run).
                    if let Ok(next) = entry.cron.find_next_occurrence(&now, false) {
                        entry.next_due = next;
                    }
                    if late_by <= chrono::Duration::seconds(MISSED_GRACE_SECONDS)
                        || entry.run_on_missed
                    {
                        due_ids.push(id.clone());
                    }
                }
                earliest_due = Some(match earliest_due {
                    Some(cur) if cur <= entry.next_due => cur,
                    _ => entry.next_due,
                });
            }

            for pb_id in due_ids {
                let sched_clone = self.clone();
                let app_clone = app.clone();
                tauri::async_runtime::spawn(async move {
                    let Ok(_permit) = sched_clone.concurrency.clone().acquire_owned().await else {
                        return;
                    };
                    // Read just this single playbook fresh right before execution.
                    if let Ok(pb) = sched_clone.products.playbook(&pb_id) {
                        if pb.schedule.as_ref().is_some_and(|s| s.enabled) {
                            let _ = sched_clone
                                .execute_playbook(&app_clone, pb, "schedule")
                                .await;
                        }
                    }
                });
            }

            // Zero-idle sleep when nothing is scheduled; otherwise sleep until
            // the earliest deadline (capped at 60s for sleep/wake & DST safety).
            match earliest_due {
                None => {
                    tokio::select! {
                        _ = self.shutdown.cancelled() => break,
                        _ = self.wake.notified() => { dirty = true; }
                    }
                }
                Some(next_at) => {
                    let sleep_dur = compute_deadline_sleep(next_at, Local::now());
                    tokio::select! {
                        _ = self.shutdown.cancelled() => break,
                        _ = self.wake.notified() => { dirty = true; }
                        _ = tokio::time::sleep(sleep_dur) => {}
                    }
                }
            }
        }
    }

    /// Return IDs of all playbooks currently executing in the background.
    pub fn running_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        ids.sort();
        ids
    }

    /// Manually trigger a playbook's scheduled execution right now (1-click "Run now").
    pub async fn run_now(&self, app: &AppHandle, playbook_id: &str) -> Result<PlaybookRunRecord> {
        let pb = self.products.playbook(playbook_id)?;
        self.execute_playbook(app, pb, "manual").await
    }

    async fn execute_playbook(
        &self,
        app: &AppHandle,
        playbook: Playbook,
        trigger: &str,
    ) -> Result<PlaybookRunRecord> {
        let cancel = self.shutdown.child_token();

        // Single-flight guard: never overlap two runs of the same playbook.
        {
            let mut guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            if guard.contains_key(&playbook.id) {
                return Err(error("This playbook is already running."));
            }
            guard.insert(playbook.id.clone(), cancel.clone());
            let mut ids: Vec<String> = guard.keys().cloned().collect();
            ids.sort();
            let _ = app.emit("playbook-run-state", json!({ "runningIds": ids }));
        }
        let _release = InFlightGuard {
            map: self.in_flight.clone(),
            id: playbook.id.clone(),
            app: app.clone(),
        };

        let started_wall = Instant::now();
        let started_at = Utc::now().to_rfc3339();
        let sched = playbook.schedule.clone();
        let mode = sched
            .as_ref()
            .map(|s| s.mode.as_str())
            .unwrap_or("agent")
            .to_owned();
        let notify_policy = sched
            .as_ref()
            .map(|s| s.notify_policy.as_str())
            .unwrap_or("on_significant")
            .to_owned();
        let agent_override = sched.as_ref().and_then(|s| s.agent_id.clone());
        let model_override = sched.as_ref().and_then(|s| s.model.clone());

        // Resolve project: bound project_id -> active project -> first project.
        let project_id = sched
            .as_ref()
            .and_then(|s| s.project_id.clone())
            .filter(|id| !id.trim().is_empty())
            .or_else(|| self.storage.load_settings().ok().and_then(|s| s.active_project_id))
            .or_else(|| {
                self.storage
                    .list_projects()
                    .ok()
                    .and_then(|list| list.into_iter().next().map(|p| p.id))
            })
            .ok_or_else(|| error("No project available for scheduled playbook execution."))?;

        let notify_state = Arc::new(Mutex::new(None::<(String, String)>));
        let mut effective_mode = mode.clone();
        let mut status = "ok".to_owned();
        let mut summary: String;
        let mut output: Option<String> = None;
        let mut err_text: Option<String> = None;

        if mode == "script" {
            let cmd = sched
                .as_ref()
                .and_then(|s| s.script_command.clone())
                .unwrap_or_default();
            let escalate = sched.as_ref().map(|s| s.escalate_to_ai).unwrap_or(false);
            match run_local_script(&self.workspace, &project_id, &cmd, cancel.clone()).await {
                Ok((exit_code, combined)) => {
                    let trimmed = combined.trim().to_owned();
                    let has_signal = exit_code != 0 || !trimmed.is_empty();
                    if cancel.is_cancelled() {
                        status = "cancelled".to_owned();
                        summary = "Cancelled by user".to_owned();
                    } else if escalate && has_signal {
                        effective_mode = "script+agent".to_owned();
                        let script_ctx = format!("Exit code: {exit_code}\n{trimmed}");
                        let tool = Arc::new(NotifyUserTool {
                            playbook_name: playbook.name.clone(),
                            recorded: notify_state.clone(),
                        });
                        match self
                            .engine
                            .run_scheduled_playbook(
                                &playbook,
                                &project_id,
                                agent_override.clone(),
                                model_override,
                                Some(script_ctx),
                                tool,
                                cancel.clone(),
                            )
                            .await
                        {
                            Ok(ai_out) => {
                                summary = first_summary_line(&ai_out, "Completed after script trigger.");
                                output = Some(truncate_chars(&ai_out, 16_000));
                            }
                            Err(e) => {
                                if cancel.is_cancelled() {
                                    status = "cancelled".to_owned();
                                    summary = "Cancelled by user".to_owned();
                                } else {
                                    status = "error".to_owned();
                                    summary = format!("AI escalation failed: {e}");
                                    err_text = Some(e.to_string());
                                }
                            }
                        }
                    } else if exit_code != 0 {
                        status = "error".to_owned();
                        summary = format!("Script exited with code {exit_code}");
                        output = if trimmed.is_empty() { None } else { Some(trimmed) };
                        err_text = Some(summary.clone());
                    } else {
                        summary = if trimmed.is_empty() {
                            "Script completed (no changes)".to_owned()
                        } else {
                            first_summary_line(&trimmed, "Script completed")
                        };
                        output = if trimmed.is_empty() { None } else { Some(trimmed) };
                    }
                }
                Err(e) => {
                    if cancel.is_cancelled() {
                        status = "cancelled".to_owned();
                        summary = "Cancelled by user".to_owned();
                    } else {
                        status = "error".to_owned();
                        summary = format!("Script error: {e}");
                        err_text = Some(e.to_string());
                    }
                }
            }
        } else {
            let tool = Arc::new(NotifyUserTool {
                playbook_name: playbook.name.clone(),
                recorded: notify_state.clone(),
            });
            match self
                .engine
                .run_scheduled_playbook(
                    &playbook,
                    &project_id,
                    agent_override,
                    model_override,
                    None,
                    tool,
                    cancel.clone(),
                )
                .await
            {
                Ok(ai_out) => {
                    summary = first_summary_line(&ai_out, "Completed");
                    output = Some(truncate_chars(&ai_out, 16_000));
                }
                Err(e) => {
                    if cancel.is_cancelled() {
                        status = "cancelled".to_owned();
                        summary = "Cancelled by user".to_owned();
                    } else {
                        status = "error".to_owned();
                        summary = format!("Run failed: {e}");
                        err_text = Some(e.to_string());
                    }
                }
            }
        }

        // Decide whether to fire a native desktop notification + taskbar dot.
        let agent_alert = notify_state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some((_, ref alert_body)) = agent_alert {
            if output.as_deref().map(str::trim).unwrap_or("").is_empty() {
                output = Some(alert_body.clone());
                if summary == "Completed" || summary.is_empty() {
                    summary = first_summary_line(alert_body, "Alert triggered");
                }
            }
        }
        let mut notified = false;
        let settings = self.storage.load_settings().unwrap_or_default();
        let allow_toast = settings.notify_on_complete_enabled();
        let allow_badge = settings.notify_taskbar_badge_enabled();

        if status != "cancelled" && notify_policy != "never" {
            if let Some((alert_title, alert_body)) = agent_alert {
                if notify_policy == "on_significant" || notify_policy == "always" {
                    crate::notifications::notify_custom(
                        app,
                        &alert_title,
                        &alert_body,
                        allow_toast,
                        allow_badge,
                    );
                    notified = true;
                    if status == "ok" {
                        status = "notified".to_owned();
                    }
                }
            } else if status == "error"
                && (notify_policy == "on_error"
                    || notify_policy == "on_significant"
                    || notify_policy == "always")
            {
                crate::notifications::notify_custom(
                    app,
                    &format!("AjelixCode — {} failed", playbook.name),
                    &summary,
                    allow_toast,
                    allow_badge,
                );
                notified = true;
            } else if notify_policy == "always" {
                crate::notifications::notify_custom(
                    app,
                    &format!("AjelixCode — {}", playbook.name),
                    &summary,
                    allow_toast,
                    allow_badge,
                );
                notified = true;
            }
        }

        let finished_at = Utc::now().to_rfc3339();
        let record = PlaybookRunRecord {
            id: Uuid::new_v4().simple().to_string()[..12].to_owned(),
            playbook_id: playbook.id.clone(),
            playbook_name: playbook.name.clone(),
            trigger: trigger.to_owned(),
            mode: effective_mode,
            started_at,
            finished_at: finished_at.clone(),
            duration_ms: started_wall.elapsed().as_millis() as u64,
            status: status.clone(),
            notified,
            summary,
            output,
            error: err_text,
        };

        let _ = self.products.append_playbook_run(&record);

        // Update playbook's `last_run_at` & `last_status` in metadata.
        if let Ok(mut latest_pb) = self.products.playbook(&playbook.id) {
            if let Some(ref mut s) = latest_pb.schedule {
                s.last_run_at = Some(finished_at);
                s.last_status = Some(status);
                let _ = self.products.save_playbook(latest_pb);
            }
        }

        let _ = app.emit("playbook-run-updated", &record);
        Ok(record)
    }
}

struct InFlightGuard {
    map: Arc<Mutex<HashMap<String, CancellationToken>>>,
    id: String,
    app: AppHandle,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.map.lock() {
            guard.remove(&self.id);
            let mut ids: Vec<String> = guard.keys().cloned().collect();
            ids.sort();
            let _ = self.app.emit("playbook-run-state", json!({ "runningIds": ids }));
        }
    }
}

fn compute_deadline_sleep(next_due: DateTime<Local>, now: DateTime<Local>) -> Duration {
    let delta = next_due.signed_duration_since(now);
    let secs = delta.num_seconds();
    if secs <= 0 {
        Duration::from_millis(250)
    } else {
        let clamped = (secs as u64).min(MAX_DEADLINE_SLEEP_SECONDS);
        let sub_nanos = (delta.subsec_nanos().max(0)) as u32;
        if clamped == MAX_DEADLINE_SLEEP_SECONDS {
            Duration::from_secs(MAX_DEADLINE_SLEEP_SECONDS)
        } else {
            Duration::new(clamped, sub_nanos)
        }
    }
}

/// Run a playbook's pre-check shell command via AjelixCode's hardened cross-platform
/// `process::run_shell_with_sandbox` (PATH hydration on Windows/macOS/Linux,
/// secret env scrubbing, bounded output, cancellation, and full process-tree teardown).
async fn run_local_script(
    workspace: &FileTree,
    project_id: &str,
    command: &str,
    cancel: CancellationToken,
) -> Result<(i32, String)> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Err(error("Script command is empty."));
    }
    let root = workspace.project_root(project_id)?;
    let out = crate::process::run_shell_with_sandbox(
        trimmed,
        Some(&root),
        Duration::from_secs(120),
        cancel,
        crate::process::DEFAULT_PROCESS_OUTPUT_LIMIT,
        crate::sandbox::SandboxPolicy::WorkspaceWrite,
    )
    .await?;
    workspace.invalidate_path_arena(&root);

    let code = out.exit_code.unwrap_or(if out.success { 0 } else { -1 });
    let mut combined = String::new();
    if !out.stdout.trim().is_empty() {
        combined.push_str(out.stdout.trim());
    }
    if !out.stderr.trim().is_empty() {
        if !combined.is_empty() {
            combined.push_str("\n--- stderr ---\n");
        }
        combined.push_str(out.stderr.trim());
    }
    Ok((code, truncate_chars(&combined, 32_000)))
}

fn first_summary_line(text: &str, fallback: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty()
                && !line.starts_with("```")
                && !line.chars().all(|c| matches!(c, '-' | '=' | '_' | '*' | ' '))
        })
        .map(|line| {
            let stripped = line
                .trim_start_matches(|c: char| matches!(c, '#' | '>' | '-' | '*' | ' ' | '\t'))
                .replace("**", "")
                .replace("__", "")
                .replace('`', "");
            stripped.trim().to_owned()
        })
        .find(|line| !line.is_empty())
        .map(|line| truncate_chars(&line, 180))
        .unwrap_or_else(|| fallback.to_owned())
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push('…');
    out
}

/// Tool injected into scheduled AI playbook runs so the agent can decide
/// whether to alert the user with a desktop notification + taskbar dot.
struct NotifyUserTool {
    playbook_name: String,
    recorded: Arc<Mutex<Option<(String, String)>>>,
}

#[async_trait]
impl AgentTool for NotifyUserTool {
    fn name(&self) -> &str {
        "notify_user"
    }

    fn description(&self) -> &str {
        "Send a desktop notification and taskbar badge alert to the user. Call this ONLY when the scheduled playbook discovers something significant, urgent, or actionable."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "title": {
                    "type": "string",
                    "description": "Short notification title (e.g. 'Urgent client email' or 'Build failure detected')."
                },
                "message": {
                    "type": "string",
                    "description": "Concise 1-2 sentence summary of what happened."
                }
            },
            "required": ["message"]
        })
    }

    async fn execute(
        &self,
        args: Value,
        _context: ToolExecutionContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let message = args
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if message.is_empty() {
            return Ok(ToolResult::error("message is required", "invalid_args"));
        }
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|t| format!("AjelixCode — {t}"))
            .unwrap_or_else(|| format!("AjelixCode — {}", self.playbook_name));
        if let Ok(mut guard) = self.recorded.lock() {
            *guard = Some((title, message));
        }
        Ok(ToolResult::success("Notification queued for user."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_cron_next_handles_standard_presets_and_rejects_invalid() {
        for expr in [
            "*/15 * * * *",
            "0 * * * *",
            "0 9 * * *",
            "0 9 * * 1-5",
            "0 9 * * 1",
        ] {
            let next = validate_cron_next(expr).unwrap_or_else(|e| panic!("{expr} failed: {e}"));
            assert!(
                DateTime::parse_from_rfc3339(&next).is_ok(),
                "expected valid RFC3339 for {expr}, got {next}"
            );
        }
        assert!(validate_cron_next("").is_err());
        assert!(validate_cron_next("not a cron").is_err());
    }

    #[test]
    fn first_summary_line_strips_markdown_and_skips_dividers() {
        let md = "---\n```\n## **Inbox Check**: `0 unread` messages\nDetails";
        assert_eq!(
            first_summary_line(md, "Fallback"),
            "Inbox Check: 0 unread messages"
        );
        assert_eq!(first_summary_line("   \n---\n", "Completed"), "Completed");
    }

    #[test]
    fn compute_deadline_sleep_caps_at_max_and_handles_past_due() {
        let now = Local::now();
        let far = now + chrono::Duration::hours(5);
        assert_eq!(
            compute_deadline_sleep(far, now),
            Duration::from_secs(MAX_DEADLINE_SLEEP_SECONDS)
        );
        let soon = now + chrono::Duration::seconds(12);
        let d = compute_deadline_sleep(soon, now);
        assert!(d >= Duration::from_secs(11) && d <= Duration::from_secs(13));
        let past = now - chrono::Duration::seconds(5);
        assert_eq!(compute_deadline_sleep(past, now), Duration::from_millis(250));
    }

    fn make_test_project(storage: &Storage, dir: &std::path::Path, id: &str) -> String {
        let proj_dir = dir.join(id);
        std::fs::create_dir_all(&proj_dir).expect("proj dir");
        let now = Utc::now().to_rfc3339();
        let project = crate::models::Project {
            id: id.to_owned(),
            name: id.to_owned(),
            path: proj_dir.to_string_lossy().into_owned(),
            created_at: now.clone(),
            updated_at: now,
            extra: Default::default(),
        };
        storage.save_project(&project).expect("save project");
        project.id
    }

    #[tokio::test]
    async fn run_local_script_captures_output_and_nonzero_exit() {
        let dir = tempfile::tempdir().expect("tempdir");
        let storage = Arc::new(Storage::new(dir.path().to_path_buf()).expect("storage"));
        let workspace = FileTree::new(storage.clone());
        let project_id = make_test_project(&storage, dir.path(), "sched-test");

        let (code, out) = run_local_script(
            &workspace,
            &project_id,
            "echo \"hello scheduled world\"",
            CancellationToken::new(),
        )
        .await
        .expect("ok script");
        assert_eq!(code, 0);
        assert!(
            out.contains("hello scheduled world"),
            "unexpected output: {out}"
        );

        let fail_cmd = if cfg!(windows) {
            "echo boom & exit /b 7"
        } else {
            "echo boom; exit 7"
        };
        let (code2, out2) = run_local_script(
            &workspace,
            &project_id,
            fail_cmd,
            CancellationToken::new(),
        )
        .await
        .expect("nonzero script");
        assert_eq!(code2, 7);
        assert!(out2.contains("boom"), "unexpected output: {out2}");
    }

    #[tokio::test]
    async fn run_local_script_cancels_promptly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let storage = Arc::new(Storage::new(dir.path().to_path_buf()).expect("storage"));
        let workspace = FileTree::new(storage.clone());
        let project_id = make_test_project(&storage, dir.path(), "sched-cancel");

        let cancel = CancellationToken::new();
        let cancel_trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            cancel_trigger.cancel();
        });

        let sleep_cmd = if cfg!(windows) {
            "ping -n 30 127.0.0.1 >nul"
        } else {
            "sleep 30"
        };
        let started = Instant::now();
        let res = run_local_script(&workspace, &project_id, sleep_cmd, cancel.clone()).await;
        let elapsed = started.elapsed();
        assert!(cancel.is_cancelled());
        assert!(
            res.is_err(),
            "expected cancellation error, got: {:?}",
            res
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "cancellation took too long: {elapsed:?}"
        );
    }
}
