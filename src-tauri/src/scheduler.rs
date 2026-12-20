//! Background cron scheduler for AjelixCode Playbooks.
//!
//! Runs while AjelixCode is open:
//! - Evaluates each enabled playbook's 5-field cron expression in local system time.
//! - Supports `agent` (AI playbook) and `script` (local shell pre-check with
//!   optional AI escalation when non-empty output or non-zero exit occurs).
//! - Exposes a `notify_user` tool to scheduled AI runs so `notifyPolicy: on_significant`
//!   alerts the user ONLY when something genuinely matters.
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

#[derive(Clone)]
pub struct PlaybookScheduler {
    products: Arc<ProductStore>,
    engine: Arc<EngineHost>,
    storage: Arc<Storage>,
    workspace: Arc<FileTree>,
    in_flight: Arc<Mutex<HashSet<String>>>,
    concurrency: Arc<Semaphore>,
    wake: Arc<Notify>,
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
            in_flight: Arc::new(Mutex::new(HashSet::new())),
            concurrency: Arc::new(Semaphore::new(MAX_CONCURRENT_SCHEDULED_RUNS)),
            wake: Arc::new(Notify::new()),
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

    async fn run_loop(self, app: AppHandle) {
        // Track (cron_expr, next_due_local) per playbook so laptop sleep doesn't
        // trigger a storm of catch-up runs unless `run_on_missed` is opted in.
        let mut schedule_state: HashMap<String, (String, DateTime<Local>)> = HashMap::new();

        loop {
            let now = Local::now();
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

                let entry = schedule_state.entry(pb.id.clone()).or_insert_with(|| {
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
                    let next = cron
                        .find_next_occurrence(&anchor, false)
                        .unwrap_or(now + chrono::Duration::minutes(1));
                    (cron_expr.clone(), next)
                });

                // Recompute next due time if the user edited the cron expression.
                if entry.0 != cron_expr {
                    if let Ok(next) = cron.find_next_occurrence(&now, false) {
                        *entry = (cron_expr.clone(), next);
                    }
                }

                if now >= entry.1 {
                    let late_by = now.signed_duration_since(entry.1);
                    // Advance immediately to the next future slot (coalescing any
                    // missed slots into at most 1 run).
                    if let Ok(next) = cron.find_next_occurrence(&now, false) {
                        entry.1 = next;
                    }
                    // If the machine slept across the scheduled tick, only run
                    // when `run_on_missed` is opted in; normal polling jitter
                    // (<= 90s) always runs on time.
                    if late_by <= chrono::Duration::seconds(MISSED_GRACE_SECONDS)
                        || sched.run_on_missed
                    {
                        let sched_clone = self.clone();
                        let app_clone = app.clone();
                        let pb_clone = pb.clone();
                        tauri::async_runtime::spawn(async move {
                            let _permit = sched_clone.concurrency.clone().acquire_owned().await;
                            let _ = sched_clone
                                .execute_playbook(&app_clone, pb_clone, "schedule")
                                .await;
                        });
                    }
                }
            }

            schedule_state.retain(|id, _| active_ids.contains(id));

            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(15)) => {}
                _ = self.wake.notified() => {}
            }
        }
    }

    /// Return IDs of all playbooks currently executing in the background.
    pub fn running_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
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
        // Single-flight guard: never overlap two runs of the same playbook.
        {
            let mut guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.insert(playbook.id.clone()) {
                return Err(error("This playbook is already running."));
            }
            let mut ids: Vec<String> = guard.iter().cloned().collect();
            ids.sort();
            let _ = app.emit("playbook-run-state", json!({ "runningIds": ids }));
        }
        let _release = InFlightGuard {
            set: self.in_flight.clone(),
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
        let summary: String;
        let mut output: Option<String> = None;
        let mut err_text: Option<String> = None;

        if mode == "script" {
            let cmd = sched
                .as_ref()
                .and_then(|s| s.script_command.clone())
                .unwrap_or_default();
            let escalate = sched.as_ref().map(|s| s.escalate_to_ai).unwrap_or(false);
            match run_local_script(&self.workspace, &project_id, &cmd).await {
                Ok((exit_code, combined)) => {
                    let trimmed = combined.trim().to_owned();
                    let has_signal = exit_code != 0 || !trimmed.is_empty();
                    if escalate && has_signal {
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
                            )
                            .await
                        {
                            Ok(ai_out) => {
                                summary = first_summary_line(&ai_out, "Completed after script trigger.");
                                output = Some(truncate_chars(&ai_out, 16_000));
                            }
                            Err(e) => {
                                status = "error".to_owned();
                                summary = format!("AI escalation failed: {e}");
                                err_text = Some(e.to_string());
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
                    status = "error".to_owned();
                    summary = format!("Script error: {e}");
                    err_text = Some(e.to_string());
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
                )
                .await
            {
                Ok(ai_out) => {
                    summary = first_summary_line(&ai_out, "Completed");
                    output = Some(truncate_chars(&ai_out, 16_000));
                }
                Err(e) => {
                    status = "error".to_owned();
                    summary = format!("Run failed: {e}");
                    err_text = Some(e.to_string());
                }
            }
        }

        // Decide whether to fire a native desktop notification + taskbar dot.
        let agent_alert = notify_state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut summary = summary;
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

        if notify_policy != "never" {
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
    set: Arc<Mutex<HashSet<String>>>,
    id: String,
    app: AppHandle,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.set.lock() {
            guard.remove(&self.id);
            let mut ids: Vec<String> = guard.iter().cloned().collect();
            ids.sort();
            let _ = self.app.emit("playbook-run-state", json!({ "runningIds": ids }));
        }
    }
}

async fn run_local_script(
    workspace: &FileTree,
    project_id: &str,
    command: &str,
) -> Result<(i32, String)> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Err(error("Script command is empty."));
    }
    let root = workspace.project_root(project_id)?;

    let mut cmd = if cfg!(windows) {
        let mut c = tokio::process::Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command", trimmed]);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            c.creation_flags(CREATE_NO_WINDOW);
        }
        c
    } else {
        let mut c = tokio::process::Command::new("sh");
        c.args(["-c", trimmed]);
        c
    };
    cmd.current_dir(&root);

    let out = tokio::time::timeout(Duration::from_secs(120), cmd.output())
        .await
        .map_err(|_| error("Script timed out after 120 seconds."))?
        .map_err(|e| error(format!("Failed to start script: {e}")))?;

    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let mut combined = String::new();
    if !stdout.trim().is_empty() {
        combined.push_str(stdout.trim());
    }
    if !stderr.trim().is_empty() {
        if !combined.is_empty() {
            combined.push_str("\n--- stderr ---\n");
        }
        combined.push_str(stderr.trim());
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
}
