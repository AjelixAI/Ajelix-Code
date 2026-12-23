use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Instant;

use ajelix_desktop_lib::error::Result;
use ajelix_desktop_lib::models::{Playbook, PlaybookRunRecord};
use chrono::{DateTime, Local, Utc};
use croner::Cron;
use tokio::process::Command;
use uuid::Uuid;

use crate::oneshot::{run_oneshot, OneShotOptions};
use crate::runtime::CliRuntime;

/// Headless cron scheduler for AjelixCode playbooks (`ajelix daemon`).
///
/// Runs scheduled script, hybrid (script → AI escalation with 0 tokens when
/// idle), and pure AI playbooks on Linux/macOS/Windows servers or laptops
/// without opening the Desktop GUI, writing run records into the shared
/// `ProductStore` so Desktop and CLI share one run history.
pub async fn run_daemon(rt: &CliRuntime, default_cwd: &Path, auto_approve: bool) -> Result<()> {
    println!(
        "AjelixCode headless playbook daemon started (workspace: {})",
        default_cwd.display()
    );
    println!("Press Ctrl+C to stop.");

    let mut next_due: HashMap<String, DateTime<Local>> = HashMap::new();
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(15));

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                println!("\nPlaybook daemon stopped.");
                break;
            }
            _ = ticker.tick() => {
                let now = Local::now();
                let playbooks = rt.playbooks();
                for pb in playbooks {
                    let Some(sched) = pb.schedule.as_ref() else { continue };
                    if !sched.enabled || sched.cron.trim().is_empty() {
                        next_due.remove(&pb.id);
                        continue;
                    }
                    let Ok(cron) = Cron::from_str(sched.cron.trim()) else {
                        continue;
                    };
                    let due = match next_due.get(&pb.id).copied() {
                        Some(t) => t,
                        None => {
                            if let Ok(next) = cron.find_next_occurrence(&now, false) {
                                next_due.insert(pb.id.clone(), next);
                                println!(
                                    "[daemon] scheduled '{}' ({}) → next run {}",
                                    pb.name,
                                    sched.cron,
                                    next.format("%Y-%m-%d %H:%M")
                                );
                            }
                            continue;
                        }
                    };
                    if now >= due {
                        if let Ok(next) = cron.find_next_occurrence(&now, false) {
                            next_due.insert(pb.id.clone(), next);
                        }
                        execute_scheduled_playbook(rt, &pb, default_cwd, auto_approve).await;
                    }
                }
            }
        }
    }

    Ok(())
}

async fn execute_scheduled_playbook(
    rt: &CliRuntime,
    pb: &Playbook,
    default_cwd: &Path,
    auto_approve: bool,
) {
    let Some(sched) = pb.schedule.as_ref() else {
        return;
    };
    let started_at = Utc::now();
    let timer = Instant::now();
    let cwd = resolve_playbook_cwd(rt, sched.project_id.as_deref(), default_cwd);
    let is_script = sched.mode.eq_ignore_ascii_case("script");

    println!(
        "[daemon] running '{}' (mode: {}, cwd: {})",
        pb.name,
        sched.mode,
        cwd.display()
    );

    let mut status = "succeeded".to_string();
    let mut summary = String::new();
    let mut output_text: Option<String> = None;
    let mut error_text: Option<String> = None;

    if is_script {
        let cmd_str = sched.script_command.as_deref().unwrap_or("").trim();
        if cmd_str.is_empty() {
            status = "failed".to_string();
            error_text = Some("Script mode enabled but scriptCommand is empty.".to_string());
        } else {
            match run_shell_command(cmd_str, &cwd).await {
                Ok((ok, combined)) => {
                    let trimmed = combined.trim().to_string();
                    if ok && trimmed.is_empty() {
                        // Hybrid 0-token idle path: script succeeded with no output.
                        summary = "Idle (0 tokens used)".to_string();
                    } else if sched.escalate_to_ai {
                        let escalation_prompt = format!(
                            "Scheduled playbook '{}' escalated from script `{}` (exit {}).\n\nScript output:\n```\n{}\n```\n\nPlaybook instructions:\n{}",
                            pb.name,
                            cmd_str,
                            if ok { "0" } else { "non-zero" },
                            trimmed,
                            pb.content
                        );
                        let opts = OneShotOptions {
                            prompt: escalation_prompt,
                            model: sched.model.clone(),
                            agent: sched.agent_id.clone(),
                            mode: "code".to_string(),
                            chat_id: None,
                            auto_approve,
                            json_output: false,
                            output_file: None,
                        };
                        match run_oneshot(rt, &cwd, opts).await {
                            Ok(0) => {
                                summary = "Escalated to AI and completed".to_string();
                                output_text = Some(trimmed);
                            }
                            Ok(_) => {
                                status = "failed".to_string();
                                summary = "AI escalation failed".to_string();
                                output_text = Some(trimmed);
                            }
                            Err(e) => {
                                status = "failed".to_string();
                                error_text = Some(e.to_string());
                            }
                        }
                    } else {
                        summary = if ok {
                            "Script completed".to_string()
                        } else {
                            status = "failed".to_string();
                            "Script exited non-zero".to_string()
                        };
                        output_text = Some(trimmed);
                    }
                }
                Err(e) => {
                    status = "failed".to_string();
                    error_text = Some(e);
                }
            }
        }
    } else {
        let prompt = if pb.content.trim().is_empty() {
            format!("Run scheduled playbook '{}': {}", pb.name, pb.description)
        } else {
            pb.content.clone()
        };
        let opts = OneShotOptions {
            prompt,
            model: sched.model.clone(),
            agent: sched.agent_id.clone(),
            mode: "code".to_string(),
            chat_id: None,
            auto_approve,
            json_output: false,
            output_file: None,
        };
        match run_oneshot(rt, &cwd, opts).await {
            Ok(0) => summary = "Completed".to_string(),
            Ok(_) => {
                status = "failed".to_string();
                summary = "Run failed".to_string();
            }
            Err(e) => {
                status = "failed".to_string();
                error_text = Some(e.to_string());
            }
        }
    }

    let record = PlaybookRunRecord {
        id: Uuid::new_v4().to_string(),
        playbook_id: pb.id.clone(),
        playbook_name: pb.name.clone(),
        trigger: "schedule".to_string(),
        mode: sched.mode.clone(),
        started_at: started_at.to_rfc3339(),
        finished_at: Utc::now().to_rfc3339(),
        duration_ms: timer.elapsed().as_millis() as u64,
        status: status.clone(),
        notified: false,
        summary: summary.clone(),
        output: output_text,
        error: error_text,
    };
    let _ = rt.products.append_playbook_run(&record);
    println!(
        "[daemon] finished '{}' → {} ({}ms) {}",
        pb.name, status, record.duration_ms, summary
    );
}

fn resolve_playbook_cwd(rt: &CliRuntime, project_id: Option<&str>, fallback: &Path) -> PathBuf {
    if let Some(pid) = project_id {
        if let Ok(proj) = rt.storage.get_project(pid) {
            let p = PathBuf::from(&proj.path);
            if p.exists() {
                return p;
            }
        }
    }
    fallback.to_path_buf()
}

async fn run_shell_command(command: &str, cwd: &Path) -> std::result::Result<(bool, String), String> {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.args(["-c", command]);
        c
    };

    let output = cmd
        .current_dir(cwd)
        .output()
        .await
        .map_err(|e| format!("failed to spawn script: {e}"))?;
    let mut combined = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&stderr);
    }
    Ok((output.status.success(), combined))
}
