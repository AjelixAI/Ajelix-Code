use std::io::{self, Write};
use std::path::{Path, PathBuf};

use ajelix_desktop_lib::engine_host::{EngineStreamEvent, SendMessageRequest, ToolResultRequest};
use ajelix_desktop_lib::error::Result;
use ajelix_desktop_lib::models::RunState;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::runtime::CliRuntime;

pub struct OneShotOptions {
    pub prompt: String,
    pub model: Option<String>,
    pub agent: Option<String>,
    pub mode: String,
    pub chat_id: Option<String>,
    pub auto_approve: bool,
    pub json_output: bool,
    pub output_file: Option<PathBuf>,
}

/// Non-interactive streaming runner for `ajelix "prompt"` (scripting & CI).
pub async fn run_oneshot(rt: &CliRuntime, cwd: &Path, opts: OneShotOptions) -> Result<i32> {
    let project = rt.ensure_project(cwd)?;
    let chat = if let Some(id) = opts.chat_id {
        rt.storage.find_chat(&id)?
    } else {
        rt.storage.create_chat(&project.id, opts.agent.clone())?
    };

    let (tx, mut rx) = mpsc::unbounded_channel();
    let files = crate::features::extract_prompt_attachments(&opts.prompt, cwd);
    let req = SendMessageRequest {
        chat_id: chat.id.clone(),
        content: opts.prompt,
        agent_id: opts.agent,
        model: opts.model,
        parent_message_id: None,
        client_request_id: Some(Uuid::new_v4().to_string()),
        reasoning_effort: None,
        version: None,
        steer_after: false,
        files,
        mode: Some(opts.mode),
        notice: false,
    };

    rt.engine.send_message_with_channel(req, tx).await?;

    let mut exit_code = 0;
    let mut stdout = io::stdout();
    let mut stderr = io::stderr();
    let mut wrote_content = false;
    let mut current_turn_text = String::new();
    let mut last_turn_text = String::new();

    while let Some(item) = rx.recv().await {
        match item {
            EngineStreamEvent::Event(ev) => {
                if opts.json_output {
                    let parsed: Value =
                        serde_json::from_str(&ev.data).unwrap_or_else(|_| json!({}));
                    let line = json!({
                        "event": ev.event,
                        "chatId": ev.chat_id,
                        "runId": ev.run_id,
                        "data": parsed,
                    });
                    let _ = writeln!(stdout, "{line}");
                    let _ = stdout.flush();
                }

                let data: Value = serde_json::from_str(&ev.data).unwrap_or(Value::Null);
                match ev.event.as_str() {
                    "content" => {
                        if let Some(text) = data.get("content").and_then(Value::as_str) {
                            current_turn_text.push_str(text);
                            if !opts.json_output {
                                let _ = write!(stdout, "{text}");
                                let _ = stdout.flush();
                                wrote_content = true;
                            }
                        }
                    }
                    "tool_start" | "tool_executing" => {
                        if !current_turn_text.trim().is_empty() {
                            last_turn_text = std::mem::take(&mut current_turn_text);
                        }
                        if ev.event == "tool_executing" && !opts.json_output {
                            let tool = data.get("tool").and_then(Value::as_str).unwrap_or("tool");
                            let _ = writeln!(stderr, "\x1b[2m▪ {tool}\x1b[0m");
                        }
                    }
                    "tool_complete" => {
                        if !opts.json_output {
                            let tool = data.get("tool").and_then(Value::as_str).unwrap_or("tool");
                            let is_err = data
                                .get("isError")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            if is_err {
                                let _ = writeln!(stderr, "\x1b[31m× {tool}\x1b[0m");
                            } else {
                                let _ = writeln!(stderr, "\x1b[32m▪ {tool}\x1b[0m");
                            }
                        }
                    }
                    "tool_request" => {
                        if let Some(req_id) = data.get("requestId").and_then(Value::as_str) {
                            let tool = data.get("tool").and_then(Value::as_str).unwrap_or("");
                            let req = if tool == "shell_approval" {
                                let answer = if opts.auto_approve {
                                    "approve_once".to_string()
                                } else {
                                    let cmd = data
                                        .pointer("/args/command")
                                        .or_else(|| data.pointer("/arguments/command"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("");
                                    let _ = writeln!(
                                        stderr,
                                        "\x1b[33m[approval denied in non-interactive mode — pass --yes to allow]\x1b[0m {cmd}"
                                    );
                                    "deny".to_string()
                                };
                                ToolResultRequest {
                                    request_id: req_id.to_string(),
                                    result: Some(answer),
                                    error: None,
                                }
                            } else {
                                ToolResultRequest {
                                    request_id: req_id.to_string(),
                                    result: None,
                                    error: Some(
                                        "Interactive questions cannot be answered in headless non-interactive mode"
                                            .to_string(),
                                    ),
                                }
                            };
                            let _ = rt.engine.submit_tool_result(req);
                        }
                    }
                    "error" => {
                        exit_code = 1;
                        if !opts.json_output {
                            let msg = data
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("Run failed");
                            let _ = writeln!(stderr, "\x1b[31mError: {msg}\x1b[0m");
                        }
                    }
                    _ => {}
                }
            }
            EngineStreamEvent::Done(done) => {
                if opts.json_output {
                    let _ = writeln!(
                        stdout,
                        "{}",
                        json!({"event": "done", "state": done.state, "chatId": done.chat_id})
                    );
                } else if wrote_content {
                    let _ = writeln!(stdout);
                }
                if matches!(done.state, RunState::Failed | RunState::Cancelled) {
                    exit_code = 1;
                } else if let Some(out_path) = &opts.output_file {
                    let final_text = if !current_turn_text.trim().is_empty() {
                        &current_turn_text
                    } else {
                        &last_turn_text
                    };
                    if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if let Err(e) = std::fs::write(out_path, final_text) {
                        let _ = writeln!(
                            stderr,
                            "\x1b[31mError writing output file {}: {e}\x1b[0m",
                            out_path.display()
                        );
                        exit_code = 1;
                    }
                }
                break;
            }
        }
    }

    Ok(exit_code)
}
