//! Headless entry point: run one task, unattended, and exit.
//!
//! Why this exists: a GUI cannot be benchmarked. Every harness on the public
//! boards is a process that takes a prompt and a workspace, works, and exits —
//! because that is the only shape a runner can drive. Without this binary the
//! harness can never appear on a leaderboard and a change can never be proven to
//! help rather than merely believed to.
//!
//! The contract is deliberately the same one harness-bench already uses for the
//! other seven harnesses, so our adapter needs no special case:
//!
//!   config.json  { base_url, model, max_tokens, temperature, context_window, max_turns }
//!   --prompt <file>     the task instruction
//!   --workspace <dir>   the only directory the agent may touch
//!   --state <dir>       HOME-like scratch, so nothing leaks between trials
//!   --trace <dir>       events.jsonl, one JSON object per line
//!
//! Exit status is the harness's own: 0 when the run completed, non-zero when it
//! failed. The BENCHMARK grades artifacts, not this code, so a task that the
//! agent fails is still exit 0 — the runner decides pass/fail.
//!
//! Nothing here writes to the trace about what the model "should" have done.
//! The trace is a record, and a record that flatters itself is worse than none.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ajelix_agent::context::AgentRunContext;
use ajelix_agent::message::AgentMessage;
use serde_json::{json, Value};

use ajelix_desktop_lib::auth::Account;
use ajelix_desktop_lib::engine_host::EngineHost;
use ajelix_desktop_lib::error::AppError;
use ajelix_desktop_lib::mcp::McpService;
use ajelix_desktop_lib::models::AgentDefinition;
use ajelix_desktop_lib::products::ProductStore;
use ajelix_desktop_lib::secrets::MemorySecrets;
use ajelix_desktop_lib::storage::Storage;
use ajelix_desktop_lib::workspace::FileTree;

/// What the runner hands us.
#[derive(Debug, serde::Deserialize)]
struct RunConfig {
    base_url: String,
    model: String,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default = "default_max_tokens")]
    max_tokens: usize,
    #[serde(default)]
    temperature: Option<f64>,
    #[serde(default = "default_context_window")]
    context_window: usize,
    #[serde(default = "default_max_turns")]
    max_turns: usize,
    #[serde(default)]
    timeout_seconds: Option<u64>,
    #[serde(default)]
    reasoning_effort: Option<String>,
}

#[derive(Debug, Default)]
struct RunMetrics {
    turns: u64,
    tool_calls: u64,
    tool_errors: u64,
    total_prompt_tokens: u64,
    total_completion_tokens: u64,
    total_cached_tokens: u64,
    total_cost_usd: f64,
    loop_status: Option<String>,
}

fn default_max_tokens() -> usize {
    8192
}
fn default_context_window() -> usize {
    200_000
}
fn default_max_turns() -> usize {
    150
}

struct Args {
    config: PathBuf,
    prompt: PathBuf,
    workspace: PathBuf,
    state: PathBuf,
    trace: PathBuf,
}

fn parse_args() -> Result<Args, String> {
    let mut config = None;
    let mut prompt = None;
    let mut workspace = None;
    let mut state = None;
    let mut trace = None;

    // The bench passes environment variables to its own entrypoint; accepting
    // them as well means this binary works both ways without a wrapper.
    let env = |key: &str| std::env::var(key).ok().map(PathBuf::from);
    config = config.or_else(|| env("AJELIX_CONFIG"));
    prompt = prompt.or_else(|| env("AJELIX_PROMPT"));
    workspace = workspace.or_else(|| env("AJELIX_WORKSPACE"));
    state = state.or_else(|| env("AJELIX_STATE"));
    trace = trace.or_else(|| env("AJELIX_TRACE"));

    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let mut take = |name: &str| -> Result<PathBuf, String> {
            args.next()
                .map(PathBuf::from)
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match flag.as_str() {
            "--config" => config = Some(take("--config")?),
            "--prompt" => prompt = Some(take("--prompt")?),
            "--workspace" => workspace = Some(take("--workspace")?),
            "--state" => state = Some(take("--state")?),
            "--trace" => trace = Some(take("--trace")?),
            "--help" | "-h" => {
                println!(
                    "ajelix-run --config <json> --prompt <file> --workspace <dir> \
                     --state <dir> --trace <dir>"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    Ok(Args {
        config: config.ok_or("--config is required")?,
        prompt: prompt.ok_or("--prompt is required")?,
        workspace: workspace.ok_or("--workspace is required")?,
        state: state.ok_or("--state is required")?,
        trace: trace.ok_or("--trace is required")?,
    })
}

/// Append one JSON line, flushed immediately.
///
/// A benchmark that loses the trace of a crashed run cannot explain the failure,
/// so every event is flushed rather than buffered.
fn emit(path: &Path, event: Value) {
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{event}");
        let _ = file.flush();
    }
}

#[tokio::main]
async fn main() {
    let args = match parse_args() {
        Ok(args) => args,
        Err(message) => {
            eprintln!("ajelix-run: {message}");
            std::process::exit(2);
        }
    };

    if let Err(message) = run(args).await {
        eprintln!("ajelix-run: {message}");
        std::process::exit(1);
    }
}

async fn run(args: Args) -> Result<(), String> {
    let config_text = std::fs::read_to_string(&args.config)
        .map_err(|e| format!("reading {}: {e}", args.config.display()))?;
    let config: RunConfig = serde_json::from_str(&config_text)
        .map_err(|e| format!("parsing {}: {e}", args.config.display()))?;
    let prompt = std::fs::read_to_string(&args.prompt)
        .map_err(|e| format!("reading {}: {e}", args.prompt.display()))?;
    if prompt.trim().is_empty() {
        return Err("the prompt file is empty".into());
    }

    // The workspace must exist: a runner that forgot to stage it should fail
    // loudly here rather than let the agent create an empty tree and be graded
    // on nothing.
    if !args.workspace.is_dir() {
        return Err(format!(
            "workspace {} is not a directory",
            args.workspace.display()
        ));
    }
    std::fs::create_dir_all(&args.trace).map_err(|e| format!("creating trace dir: {e}"))?;
    std::fs::create_dir_all(&args.state).map_err(|e| format!("creating state dir: {e}"))?;
    let events = args.trace.join("events.jsonl");
    let started = std::time::Instant::now();

    // Private app data under --state, so two trials cannot share history, keys
    // or chat records.
    let data_dir = args.state.join("ajelix-data");
    std::fs::create_dir_all(&data_dir).map_err(|e| format!("creating data dir: {e}"))?;

    emit(
        &events,
        json!({"type": "start", "model": config.model,
               "workspace": args.workspace, "max_turns": config.max_turns}),
    );

    // Register the workspace as a real project: the whole tool layer resolves
    // paths through it, so a project row is what makes `read_file` and `bash`
    // operate inside the task instead of nowhere.
    let storage = Arc::new(
        Storage::new(data_dir.clone()).map_err(|e| format!("opening storage: {e}"))?,
    );
    let workspace_path = std::path::absolute(&args.workspace)
        .map_err(|e| format!("resolving workspace: {e}"))?;
    let project_id = uuid::Uuid::new_v4();
    let project = ajelix_desktop_lib::models::Project {
        id: project_id.to_string(),
        name: "bench".to_owned(),
        path: workspace_path.to_string_lossy().into_owned(),
        created_at: chrono::Utc::now().to_rfc3339(),
        updated_at: chrono::Utc::now().to_rfc3339(),
        extra: Default::default(),
    };
    storage
        .save_project(&project)
        .map_err(|e| format!("registering workspace project: {e}"))?;

    // The message store appends into a CHAT, so one must exist before the run.
    // A bench trial is one chat: its transcript is the trajectory.
    let chat = storage
        .create_chat(&project_id.to_string(), Some("ajelix".to_owned()))
        .map_err(|e| format!("creating the trial chat: {e}"))?;

    let workspace = Arc::new(FileTree::new(storage.clone()));
    let products = ProductStore::new(storage.clone());
    let mcp = McpService::new(Arc::new(MemorySecrets::default()));
    let auth = Arc::new(ajelix_desktop_lib::auth::AuthManager::new(data_dir.clone()));
    let host = EngineHost::new(
        storage.clone(),
        products,
        workspace.clone(),
        mcp,
        auth,
    );

    let definition = AgentDefinition {
        id: "ajelix".to_owned(),
        name: "Ajelix".to_owned(),
        description: "Headless bench harness".to_owned(),
        instructions: String::new(),
        model: Some(config.model.clone()),
        skill_ids: Vec::new(),
        plugin_ids: Vec::new(),
        mcp_ids: Vec::new(),
        playbook_ids: Vec::new(),
        tools: None,
        // Headless runs have no interactive user for `question`, no UI panel
        // for `todo_write`, and no image generation needs — omit their schemas.
        disabled_tools: vec![
            "question".to_owned(),
            "todo_write".to_owned(),
            "generate_image".to_owned(),
        ],
        enabled: true,
        created_at: chrono::Utc::now().to_rfc3339(),
        updated_at: chrono::Utc::now().to_rfc3339(),
        extra: Default::default(),
    };

    let mut context = AgentRunContext::default();
    context.user_id = "bench".to_owned();
    context.chat_id = uuid::Uuid::parse_str(&chat.id).unwrap_or_else(|_| uuid::Uuid::new_v4());
    context.project_id = project_id;
    context.model = config.model.clone();
    context.max_context_tokens = config.context_window;
    context.max_output_tokens = Some(config.max_tokens);
    context.current_agent_id = Some("ajelix".to_owned());
    if let Some(temp) = config.temperature {
        context.temperature = Some(temp);
    }
    if let Some(effort) = config.reasoning_effort.as_deref() {
        let trimmed = effort.trim();
        if !trimmed.is_empty() {
            context.reasoning_effort = Some(trimmed.to_owned());
        }
    }
    if let Some(timeout_secs) = config.timeout_seconds {
        if timeout_secs > 0 {
            context.state.set("run_timeout_secs", timeout_secs);
        }
    }

    // The token is fixed for the life of the run: the provider takes it at
    // construction. A caller driving many tasks must renew BETWEEN runs, so this
    // warns when the token is short-lived rather than letting a long suite die
    // mid-flight on a 401 that reads like a task failure.
    if let Ok(expires) = std::env::var("AJELIX_TOKEN_EXPIRES_IN") {
        if let Ok(seconds) = expires.parse::<u64>() {
            if seconds < 3600 {
                emit(
                    &events,
                    json!({"type": "warning", "warning": "short_lived_token",
                           "expires_in_seconds": seconds,
                           "detail": "renew the token between runs, or long suites will fail on 401"}),
                );
            }
        }
    }

    let api_key = config
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            [
                "AJELIX_API_KEY",
                "OPENAI_API_KEY",
                "ANTHROPIC_API_KEY",
                "OPENROUTER_API_KEY",
            ]
            .iter()
            .find_map(|k| {
                std::env::var(k)
                    .ok()
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty())
            })
        })
        .unwrap_or_else(|| "local-no-auth".to_owned());

    let provider_settings = ajelix_desktop_lib::auth::ProviderSettings {
        base_url: config.base_url.clone(),
        model: config.model.clone(),
        access_token: api_key,
    };

    // Every agent event goes to the trace. A benchmark that cannot explain a
    // failure can only be re-run, and re-running costs the same minutes again.
    let trace_file = events.clone();
    let metrics = Arc::new(std::sync::Mutex::new(RunMetrics::default()));
    let metrics_sink = metrics.clone();
    let tracer: Option<Arc<dyn Fn(Value) + Send + Sync>> = Some(Arc::new(move |event: Value| {
        if let Ok(mut m) = metrics_sink.lock() {
            match event.get("type").and_then(Value::as_str) {
                Some("TurnComplete") => {
                    m.turns += 1;
                }
                Some("ToolCallComplete") => {
                    m.tool_calls += 1;
                    if event
                        .get("isError")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        m.tool_errors += 1;
                    }
                }
                Some("LoopComplete") => {
                    if let Some(status) = event.get("status").and_then(Value::as_str) {
                        m.loop_status = Some(status.to_owned());
                    }
                    if let Some(usage) = event.get("usage") {
                        m.total_prompt_tokens = usage
                            .get("promptTokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(m.total_prompt_tokens);
                        m.total_completion_tokens = usage
                            .get("completionTokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(m.total_completion_tokens);
                        m.total_cached_tokens = usage
                            .get("cachedTokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(m.total_cached_tokens);
                        m.total_cost_usd = usage
                            .get("cost")
                            .and_then(Value::as_f64)
                            .unwrap_or(m.total_cost_usd);
                    }
                }
                _ => {}
            }
        }
        if let Ok(mut handle) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&trace_file)
        {
            use std::io::Write;
            let _ = writeln!(handle, "{event}");
            let _ = handle.flush();
        }
    }));

    let outcome = host
        .run_child_agent(
            context,
            AgentMessage::user(prompt),
            definition,
            config.model.clone(),
            provider_settings,
            Account {
                subject: "bench".to_owned(),
                email: None,
                name: None,
                org: None,
                tenant_id: None,
            },
            tokio_util::sync::CancellationToken::new(),
            None,
            // The bench config's turn budget, now actually enforced.
            Some(config.max_turns),
            tracer,
        )
        .await;

    let elapsed = started.elapsed().as_secs_f64();
    let m = metrics.lock().unwrap_or_else(|e| e.into_inner());
    let cache_hit_ratio = if m.total_prompt_tokens > 0 {
        ((m.total_cached_tokens as f64 / m.total_prompt_tokens as f64) * 1000.0).round() / 1000.0
    } else {
        0.0
    };
    let is_budget_stop = matches!(
        m.loop_status.as_deref(),
        Some("MaxDepthExceeded" | "MaxToolCallsExceeded" | "Timeout")
    );

    let write_summary = |ok: bool, status: &str, error_msg: Option<&str>| {
        let summary = json!({
            "ok": ok,
            "status": status,
            "model": config.model,
            "seconds": (elapsed * 1000.0).round() / 1000.0,
            "turns": m.turns,
            "tool_calls": m.tool_calls,
            "tool_errors": m.tool_errors,
            "total_prompt_tokens": m.total_prompt_tokens,
            "total_completion_tokens": m.total_completion_tokens,
            "total_cached_tokens": m.total_cached_tokens,
            "cache_hit_ratio": cache_hit_ratio,
            "total_cost_usd": m.total_cost_usd,
            "error": error_msg,
        });
        let _ = std::fs::write(
            args.trace.join("summary.json"),
            serde_json::to_string_pretty(&summary).unwrap_or_else(|_| summary.to_string()),
        );
    };

    match outcome {
        Ok(answer) => {
            let status = m.loop_status.as_deref().unwrap_or("Completed");
            emit(
                &events,
                json!({"type": "finish", "ok": true, "status": status, "seconds": elapsed,
                       "answer_chars": answer.len(),
                       "total_prompt_tokens": m.total_prompt_tokens,
                       "total_completion_tokens": m.total_completion_tokens,
                       "total_cached_tokens": m.total_cached_tokens,
                       "cache_hit_ratio": cache_hit_ratio,
                       "total_cost_usd": m.total_cost_usd}),
            );
            write_summary(true, status, None);
            // The answer is evidence, not grading input; the runner scores
            // artifacts. Writing it keeps a trajectory reviewable by hand.
            let _ = std::fs::write(args.trace.join("answer.txt"), &answer);
            Ok(())
        }
        Err(error) if is_budget_stop => {
            // Budget caps (max_turns, consecutive-tool guard, timeout) are NOT
            // harness crashes: exit 0 so Harbor / the benchmark still grades
            // whatever artifacts the agent produced in the workspace.
            let status = m.loop_status.as_deref().unwrap_or("Incomplete");
            let msg = error.to_string();
            emit(
                &events,
                json!({"type": "finish", "ok": true, "status": status, "seconds": elapsed,
                       "incomplete_reason": msg,
                       "total_prompt_tokens": m.total_prompt_tokens,
                       "total_completion_tokens": m.total_completion_tokens,
                       "total_cached_tokens": m.total_cached_tokens,
                       "cache_hit_ratio": cache_hit_ratio,
                       "total_cost_usd": m.total_cost_usd}),
            );
            write_summary(true, status, Some(&msg));
            Ok(())
        }
        Err(error) => {
            let status = m.loop_status.as_deref().unwrap_or("Error");
            let msg = error.to_string();
            emit(
                &events,
                json!({"type": "finish", "ok": false, "status": status, "seconds": elapsed,
                       "error": msg,
                       "total_prompt_tokens": m.total_prompt_tokens,
                       "total_completion_tokens": m.total_completion_tokens,
                       "total_cached_tokens": m.total_cached_tokens,
                       "cache_hit_ratio": cache_hit_ratio,
                       "total_cost_usd": m.total_cost_usd}),
            );
            write_summary(false, status, Some(&msg));
            Err(msg)
        }
    }
}

/// Keep the unused-import checker honest about the error type we convert.
#[allow(dead_code)]
fn _typecheck(error: AppError) -> String {
    error.to_string()
}
