mod daemon;
mod features;
mod oneshot;
mod runtime;
mod service;
mod tui;
mod updater;

use std::io::{self, IsTerminal, Read};
use std::path::PathBuf;
use std::process::ExitCode;

use ajelix_desktop_lib::provider_config::UpsertProviderRequest;
use clap::{Parser, Subcommand};

use crate::oneshot::OneShotOptions;
use crate::runtime::{format_billing_badge, CliRuntime};

#[derive(Parser, Debug)]
#[command(
    name = "ajelix",
    version,
    about = "AjelixCode — local-first AI coding agent (native TUI & CLI)"
)]
struct Cli {
    /// Optional one-shot prompt (omit to launch the interactive Ajelix TUI)
    #[arg(value_name = "PROMPT")]
    prompt: Option<String>,

    /// Working directory (defaults to current directory)
    #[arg(short = 'C', long = "cwd", global = true)]
    cwd: Option<PathBuf>,

    /// Launch inside an isolated git worktree (`ajelix/<NAME>`) for parallel agent runs
    #[arg(short = 'w', long = "worktree", value_name = "NAME", global = true)]
    worktree: Option<String>,

    /// Override data directory (defaults to shared AjelixCode Desktop data dir)
    #[arg(long = "data-dir", global = true)]
    data_dir: Option<PathBuf>,

    /// Model ID to use for this session or one-shot run
    #[arg(short = 'm', long = "model", global = true)]
    model: Option<String>,

    /// Agent ID or name to use
    #[arg(short = 'a', long = "agent", global = true)]
    agent: Option<String>,

    /// Execution mode: code (default) or plan (read-only)
    #[arg(long = "mode", default_value = "code", global = true)]
    mode: String,

    /// Resume a specific chat session ID
    #[arg(long = "chat", global = true)]
    chat: Option<String>,

    /// Auto-approve shell commands in non-interactive one-shot mode
    #[arg(short = 'y', long = "yes")]
    yes: bool,

    /// Emit raw NDJSON events in one-shot mode (for scripting / CI)
    #[arg(long = "json")]
    json: bool,

    /// Write final assistant response text to a file in one-shot mode
    #[arg(short = 'o', long = "output", value_name = "FILE", global = true)]
    output: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Sign in to Ajelix Cloud (browser locally, or 8-character device code over SSH)
    Login {
        /// Force 8-character device-code login (recommended for SSH / remote servers)
        #[arg(long)]
        device: bool,
    },
    /// Sign out of Ajelix Cloud
    Logout,
    /// Update AjelixCode CLI to the latest release
    Update,
    /// Uninstall AjelixCode CLI binary
    Uninstall,
    /// Show account, billing, active workspace, and available models
    Status,
    /// Resume a recent conversation in the interactive TUI
    Resume {
        /// Optional chat ID (opens interactive picker if omitted)
        chat_id: Option<String>,
    },
    /// List available models
    Models,
    /// List available agents
    Agents,
    /// Manage local & custom OpenAI-compatible model providers (Ollama, LM Studio, vLLM, Custom)
    Provider {
        #[command(subcommand)]
        action: ProviderAction,
    },
    /// Connect local apps (Blender, Figma, etc.) or remote servers via MCP (shared with Desktop)
    Mcp {
        #[command(subcommand)]
        action: McpAction,
    },
    /// List and run saved AjelixCode playbooks
    Playbook {
        #[command(subcommand)]
        action: PlaybookAction,
    },
    /// Scan the current repository and generate/update AGENTS.md project memory
    Init,
    /// Run scheduled hybrid/AI playbooks headless in the background
    Daemon {
        /// Auto-approve shell commands during scheduled AI runs
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },
    /// Install, remove, or check the 24/7 background playbook service (systemd / schtasks / launchd)
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
}

#[derive(Subcommand, Debug)]
enum ServiceAction {
    /// Show whether the 24/7 background playbook daemon service is active
    Status,
    /// Install & start the 24/7 background playbook daemon service
    Install,
    /// Stop & remove the 24/7 background playbook daemon service
    Uninstall,
}

#[derive(Subcommand, Debug)]
enum McpAction {
    /// List configured local (stdio) and remote (HTTP) MCP servers
    List,
    /// Auto-detect running/installed local apps (Blender, Figma, Playwright, Docker) and existing local MCP configs
    Discover {
        /// Automatically import a detected server by name or key (e.g. `ajelix mcp discover --connect blender`)
        #[arg(long)]
        connect: Option<String>,
    },
    /// Add a local stdio MCP server (`ajelix mcp add blender -- uvx blender-mcp`) or remote HTTP server (`--url`)
    Add {
        /// Server name (e.g. blender)
        name: String,
        /// Remote Streamable HTTP MCP server URL (omit for local stdio command)
        #[arg(long)]
        url: Option<String>,
        /// Optional Authorization bearer token for remote HTTP servers
        #[arg(long)]
        token: Option<String>,
        /// Environment variables for local stdio servers (repeatable: -e KEY=VALUE)
        #[arg(short = 'e', long = "env")]
        env: Vec<String>,
        /// Optional working directory for local stdio servers
        #[arg(long)]
        cwd: Option<String>,
        /// Local command and arguments after `--` (e.g. `-- uvx blender-mcp`)
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// Test an MCP server and print its discovered tools
    Test {
        /// Server name or ID
        target: String,
    },
    /// Remove an MCP server by name or ID
    Remove {
        /// Server name or ID
        target: String,
    },
}

#[derive(Subcommand, Debug)]
enum ProviderAction {
    /// List configured local/custom providers
    List,
    /// Add or update a local/custom provider (shared with AjelixCode Desktop)
    Add {
        /// Preset: ollama | lmstudio | vllm | llamacpp | custom
        #[arg(long, default_value = "ollama")]
        preset: String,
        /// Display name (defaults to preset name)
        #[arg(long)]
        name: Option<String>,
        /// OpenAI-compatible base URL (defaults to preset URL)
        #[arg(long)]
        url: Option<String>,
        /// Default model ID
        #[arg(long)]
        model: Option<String>,
        /// Optional API key (stored securely in OS keyring)
        #[arg(long)]
        api_key: Option<String>,
        /// Optional context window size in tokens (e.g. 131072)
        #[arg(long)]
        context_window: Option<usize>,
    },
    /// Test connectivity to a configured provider by name or ID
    Test {
        /// Provider name or ID
        target: String,
    },
    /// Remove a configured provider by name or ID
    Remove {
        /// Provider name or ID
        target: String,
    },
}

#[derive(Subcommand, Debug)]
enum PlaybookAction {
    /// List all saved playbooks
    List,
    /// Run a saved playbook by name or ID in the current workspace
    Run {
        /// Playbook name or ID
        target: String,
        /// Auto-approve shell commands
        #[arg(short = 'y', long = "yes")]
        yes: bool,
        /// Emit raw NDJSON events
        #[arg(long = "json")]
        json: bool,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    updater::cleanup_old_binary();
    let cli = Cli::parse();
    let cwd = match cli.cwd {
        Some(dir) => dir,
        None => match std::env::current_dir() {
            Ok(d) => d,
            Err(e) => {
                eprintln!("Error: could not read current directory: {e}");
                return ExitCode::from(1);
            }
        },
    };

    let rt = match CliRuntime::open(cli.data_dir) {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("Error: failed to initialize Ajelix runtime: {e}");
            return ExitCode::from(1);
        }
    };

    let cwd = if let Some(wt_name) = cli.worktree.as_deref() {
        match features::ensure_git_worktree(&cwd, rt.storage.root(), wt_name) {
            Ok((wt_path, branch)) => {
                eprintln!("Worktree ready: {} ({branch})", wt_path.display());
                wt_path
            }
            Err(e) => {
                eprintln!("Error creating git worktree '{wt_name}': {e}");
                return ExitCode::from(1);
            }
        }
    } else {
        cwd
    };

    match cli.command {
        Some(Commands::Login { device }) => match cmd_login(&rt, device).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("Sign-in failed: {e}");
                ExitCode::from(1)
            }
        },
        Some(Commands::Logout) => match rt.auth.sign_out().await {
            Ok(()) => {
                println!("Signed out of Ajelix Cloud.");
                if ajelix_desktop_lib::auth::env_api_key().is_some() {
                    println!("Note: AJELIX_API_KEY is still set in your shell environment.");
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("Sign-out failed: {e}");
                ExitCode::from(1)
            }
        },
        Some(Commands::Update) => cmd_update().await,
        Some(Commands::Uninstall) => cmd_uninstall(),
        Some(Commands::Status) => match cmd_status(&rt, &cwd).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("Error: {e}");
                ExitCode::from(1)
            }
        },
        Some(Commands::Models) => {
            let models = rt.models().await;
            if models.is_empty() {
                println!("No models available. Run `ajelix login` or `ajelix provider add --preset ollama`.");
            } else {
                for m in models {
                    let label = m.name.as_deref().unwrap_or(&m.id);
                    println!("{:<40} {}", m.id, label);
                }
            }
            ExitCode::SUCCESS
        }
        Some(Commands::Agents) => {
            let agents = rt.agents();
            if agents.is_empty() {
                println!("Using built-in General agent.");
            } else {
                for a in agents {
                    println!("{:<24} {}", a.name, a.description);
                }
            }
            ExitCode::SUCCESS
        }
        Some(Commands::Provider { action }) => cmd_provider(&rt, action).await,
        Some(Commands::Playbook { action }) => {
            cmd_playbook(
                &rt,
                &cwd,
                action,
                cli.model,
                cli.agent,
                normalize_mode(&cli.mode),
                cli.output,
            )
            .await
        }
        Some(Commands::Init) => {
            let opts = OneShotOptions {
                prompt: INIT_REPO_PROMPT.to_string(),
                model: cli.model,
                agent: cli.agent,
                mode: "code".to_string(),
                chat_id: None,
                auto_approve: cli.yes,
                json_output: cli.json,
                output_file: cli.output,
            };
            match oneshot::run_oneshot(&rt, &cwd, opts).await {
                Ok(code) => ExitCode::from(code as u8),
                Err(e) => {
                    eprintln!("Error: {e}");
                    ExitCode::from(1)
                }
            }
        }
        Some(Commands::Mcp { action }) => cmd_mcp(&rt, action).await,
        Some(Commands::Daemon { yes }) => match daemon::run_daemon(&rt, &cwd, yes).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("Daemon error: {e}");
                ExitCode::from(1)
            }
        },
        Some(Commands::Service { action }) => match action {
            ServiceAction::Status => {
                let st = service::query_status();
                println!(
                    "24/7 Playbook Daemon: {} · {}",
                    if st.active {
                        "ACTIVE"
                    } else if st.installed {
                        "INSTALLED (inactive)"
                    } else {
                        "NOT INSTALLED"
                    },
                    st.detail
                );
                ExitCode::SUCCESS
            }
            ServiceAction::Install => match service::install_service(&cwd) {
                Ok(msg) => {
                    println!("{msg}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("Service install failed: {e}");
                    ExitCode::from(1)
                }
            },
            ServiceAction::Uninstall => match service::uninstall_service() {
                Ok(msg) => {
                    println!("{msg}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("Service uninstall failed: {e}");
                    ExitCode::from(1)
                }
            },
        },
        Some(Commands::Resume { chat_id }) => {
            let opts = tui::TuiOptions {
                cwd,
                model: cli.model,
                agent: cli.agent,
                mode: normalize_mode(&cli.mode),
                chat_id,
                open_resume_picker: true,
            };
            match tui::run_tui(rt, opts).await {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("Error: {e}");
                    ExitCode::from(1)
                }
            }
        }
        None => {
            let piped = read_piped_stdin();
            if cli.prompt.is_some() || piped.is_some() {
                let prompt = match (cli.prompt, piped) {
                    (Some(p), Some(stdin_text)) => format!(
                        "{p}\n\nPiped stdin:\n```\n{stdin_text}\n```"
                    ),
                    (Some(p), None) => p,
                    (None, Some(stdin_text)) => format!(
                        "Analyze the piped input below and help with it:\n\n```\n{stdin_text}\n```"
                    ),
                    (None, None) => unreachable!(),
                };
                let opts = OneShotOptions {
                    prompt,
                    model: cli.model,
                    agent: cli.agent,
                    mode: normalize_mode(&cli.mode),
                    chat_id: cli.chat,
                    auto_approve: cli.yes,
                    json_output: cli.json,
                    output_file: cli.output,
                };
                match oneshot::run_oneshot(&rt, &cwd, opts).await {
                    Ok(code) => ExitCode::from(code as u8),
                    Err(e) => {
                        eprintln!("Error: {e}");
                        ExitCode::from(1)
                    }
                }
            } else {
                let opts = tui::TuiOptions {
                    cwd,
                    model: cli.model,
                    agent: cli.agent,
                    mode: normalize_mode(&cli.mode),
                    chat_id: cli.chat,
                    open_resume_picker: false,
                };
                match tui::run_tui(rt, opts).await {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(e) => {
                        eprintln!("Error: {e}");
                        ExitCode::from(1)
                    }
                }
            }
        }
    }
}

pub const INIT_REPO_PROMPT: &str = "Inspect this repository (README, build manifests, scripts, test suites, and top-level layout) and create or update a concise, practical `AGENTS.md` file at the project root covering: architecture overview, exact build/test/lint commands, coding conventions, and key entry points. Keep it crisp and actionable.";

fn read_piped_stdin() -> Option<String> {
    let stdin = io::stdin();
    if stdin.is_terminal() {
        return None;
    }
    const MAX_PIPED_BYTES: u64 = 256 * 1024;
    let mut buf = String::new();
    let _ = stdin.take(MAX_PIPED_BYTES).read_to_string(&mut buf);
    let trimmed = buf.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn normalize_mode(raw: &str) -> String {
    if raw.eq_ignore_ascii_case("plan") {
        "plan".to_string()
    } else {
        "code".to_string()
    }
}

fn preset_default_url(preset: &str) -> &'static str {
    match preset.to_ascii_lowercase().as_str() {
        "ollama" => "http://localhost:11434/v1",
        "lmstudio" => "http://localhost:1234/v1",
        "vllm" => "http://localhost:8000/v1",
        "llamacpp" => "http://localhost:8080/v1",
        _ => "",
    }
}

async fn cmd_provider(rt: &CliRuntime, action: ProviderAction) -> ExitCode {
    match action {
        ProviderAction::List => {
            let providers = rt.list_providers();
            if providers.is_empty() {
                println!("No custom/local providers configured.");
                println!("Add one with: ajelix provider add --preset ollama");
            } else {
                for p in providers {
                    let state = if p.enabled { "enabled" } else { "disabled" };
                    let key = if p.has_api_key { "key:yes" } else { "key:no" };
                    println!("{:<18} {:<10} {:<36} ({state}, {key})", p.name, p.preset, p.base_url);
                }
            }
            ExitCode::SUCCESS
        }
        ProviderAction::Add {
            preset,
            name,
            url,
            model,
            api_key,
            context_window,
        } => {
            let base_url = url.unwrap_or_else(|| preset_default_url(&preset).to_string());
            if base_url.trim().is_empty() {
                eprintln!("Error: --url is required for custom providers.");
                return ExitCode::from(1);
            }
            let req = UpsertProviderRequest {
                id: None,
                name: name.unwrap_or_default(),
                preset,
                base_url,
                default_model: model.unwrap_or_default(),
                enabled: true,
                api_key,
                clear_api_key: false,
                context_window,
            };
            match rt.upsert_provider(req.clone()) {
                Ok(saved) => {
                    println!("Saved provider '{}' ({})", saved.name, saved.base_url);
                    let test_req = UpsertProviderRequest {
                        id: Some(saved.id),
                        ..req
                    };
                    let res = rt.test_provider(test_req).await;
                    if res.ok {
                        println!(
                            "Connection OK · {} model(s) discovered{}",
                            res.models_count,
                            if res.sample_models.is_empty() {
                                String::new()
                            } else {
                                format!(" ({})", res.sample_models.join(", "))
                            }
                        );
                    } else if let Some(err) = res.error {
                        println!("Note: saved, but connection check returned: {err}");
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("Error: {e}");
                    ExitCode::from(1)
                }
            }
        }
        ProviderAction::Test { target } => {
            let providers = rt.list_providers();
            let Some(found) = providers.into_iter().find(|p| {
                p.id.eq_ignore_ascii_case(&target) || p.name.eq_ignore_ascii_case(&target)
            }) else {
                eprintln!("Provider '{target}' not found. Run `ajelix provider list`.");
                return ExitCode::from(1);
            };
            let res = rt
                .test_provider(UpsertProviderRequest {
                    id: Some(found.id),
                    name: found.name.clone(),
                    preset: found.preset,
                    base_url: found.base_url,
                    default_model: found.default_model,
                    enabled: found.enabled,
                    api_key: None,
                    clear_api_key: false,
                    context_window: found.context_window,
                })
                .await;
            if res.ok {
                println!(
                    "Connected to '{}' · {} model(s){}",
                    found.name,
                    res.models_count,
                    if res.sample_models.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", res.sample_models.join(", "))
                    }
                );
                ExitCode::SUCCESS
            } else {
                eprintln!(
                    "Connection failed: {}",
                    res.error.unwrap_or_else(|| "unknown error".into())
                );
                ExitCode::from(1)
            }
        }
        ProviderAction::Remove { target } => {
            let providers = rt.list_providers();
            let Some(found) = providers.into_iter().find(|p| {
                p.id.eq_ignore_ascii_case(&target) || p.name.eq_ignore_ascii_case(&target)
            }) else {
                eprintln!("Provider '{target}' not found. Run `ajelix provider list`.");
                return ExitCode::from(1);
            };
            match rt.delete_provider(&found.id) {
                Ok(()) => {
                    println!("Removed provider '{}'.", found.name);
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("Error: {e}");
                    ExitCode::from(1)
                }
            }
        }
    }
}

async fn cmd_playbook(
    rt: &CliRuntime,
    cwd: &std::path::Path,
    action: PlaybookAction,
    model: Option<String>,
    agent: Option<String>,
    mode: String,
    output_file: Option<PathBuf>,
) -> ExitCode {
    match action {
        PlaybookAction::List => {
            let list = rt.playbooks();
            if list.is_empty() {
                println!("No playbooks saved yet.");
            } else {
                for p in list {
                    let sched = p
                        .schedule
                        .as_ref()
                        .filter(|s| s.enabled)
                        .map(|s| format!(" [cron: {}]", s.cron))
                        .unwrap_or_default();
                    println!("{:<28} {}{}", p.name, p.description, sched);
                }
            }
            ExitCode::SUCCESS
        }
        PlaybookAction::Run { target, yes, json } => {
            let list = rt.playbooks();
            let Some(pb) = list.into_iter().find(|p| {
                p.id.eq_ignore_ascii_case(&target) || p.name.eq_ignore_ascii_case(&target)
            }) else {
                eprintln!("Playbook '{target}' not found. Run `ajelix playbook list`.");
                return ExitCode::from(1);
            };
            let prompt = if pb.content.trim().is_empty() {
                format!("Run playbook '{}': {}", pb.name, pb.description)
            } else {
                pb.content
            };
            let opts = OneShotOptions {
                prompt,
                model: model.or_else(|| pb.schedule.as_ref().and_then(|s| s.model.clone())),
                agent: agent.or_else(|| pb.schedule.as_ref().and_then(|s| s.agent_id.clone())),
                mode,
                chat_id: None,
                auto_approve: yes,
                json_output: json,
                output_file,
            };
            match oneshot::run_oneshot(rt, cwd, opts).await {
                Ok(code) => ExitCode::from(code as u8),
                Err(e) => {
                    eprintln!("Error: {e}");
                    ExitCode::from(1)
                }
            }
        }
    }
}

/// Copies `text` to the user's local clipboard over SSH via the standard OSC 52
/// terminal escape sequence (supported by MobaXterm, Windows Terminal, iTerm2,
/// Kitty, WezTerm, Alacritty, tmux, etc.).
pub(crate) fn copy_via_osc52(text: &str) {
    let encoded = base64_encode(text.as_bytes());
    let mut out = io::stdout();
    let _ = io::Write::write_all(&mut out, format!("\x1b]52;c;{encoded}\x07").as_bytes());
    let _ = io::Write::flush(&mut out);
}

pub(crate) fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

async fn cmd_update() -> ExitCode {
    println!("Checking for updates (current v{})…", env!("CARGO_PKG_VERSION"));
    match updater::perform_self_update(false).await {
        Ok(updater::UpdateOutcome::AlreadyUpToDate(ver)) => {
            println!("AjelixCode CLI is already up to date (v{ver}).");
            ExitCode::SUCCESS
        }
        Ok(updater::UpdateOutcome::Updated { from, to, path }) => {
            println!("Updated AjelixCode CLI v{from} → v{to} ({})", path.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("Update failed: {e}");
            ExitCode::from(1)
        }
    }
}

fn cmd_uninstall() -> ExitCode {
    match std::env::current_exe() {
        Ok(exe) => {
            #[cfg(windows)]
            {
                println!("To uninstall AjelixCode CLI on Windows, remove:\n  {}", exe.display());
                println!("Run in PowerShell: Remove-Item -Force \"{}\"", exe.display());
                ExitCode::SUCCESS
            }
            #[cfg(not(windows))]
            {
                match std::fs::remove_file(&exe) {
                    Ok(()) => {
                        println!("Removed AjelixCode CLI ({}).", exe.display());
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("Could not remove {}: {e}", exe.display());
                        ExitCode::from(1)
                    }
                }
            }
        }
        Err(e) => {
            eprintln!("Could not locate current executable: {e}");
            ExitCode::from(1)
        }
    }
}

async fn run_device_login_cli(
    rt: &CliRuntime,
) -> ajelix_desktop_lib::error::Result<ajelix_desktop_lib::auth::Account> {
    let dev = rt
        .auth
        .begin_device_sign_in()
        .await
        .map_err(|e| ajelix_desktop_lib::error::error(e.to_string()))?;

    let full_url = format!("{}?code={}", dev.verification_uri, dev.user_code);
    if ajelix_desktop_lib::auth::is_headless_or_ssh() {
        copy_via_osc52(&full_url);
    } else {
        let _ = ajelix_desktop_lib::auth::try_open_browser(full_url.clone()).await;
    }

    println!("\nSign in to Ajelix Cloud\n");
    println!("  1. Open:  {full_url}");
    println!("  2. Code:  {}\n", dev.user_code);
    println!("Waiting for approval in your browser… (Ctrl+C to cancel)");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(dev.expires_in);
    let interval = std::time::Duration::from_secs(dev.interval.max(3));
    loop {
        if std::time::Instant::now() >= deadline {
            return Err(ajelix_desktop_lib::error::error(
                "device sign-in timed out — please run `ajelix login` again",
            ));
        }
        tokio::time::sleep(interval).await;
        match rt.auth.poll_device_sign_in(&dev).await {
            Ok(Some(account)) => return Ok(account),
            Ok(None) => continue,
            Err(e) => return Err(ajelix_desktop_lib::error::error(e.to_string())),
        }
    }
}

async fn cmd_login(rt: &CliRuntime, _force_device: bool) -> ajelix_desktop_lib::error::Result<()> {
    let account = run_device_login_cli(rt).await?;
    let who = account
        .email
        .as_deref()
        .or(account.name.as_deref())
        .unwrap_or(&account.subject);
    println!("\nSigned in as {who}.");
    if let Some(billing) = rt.auth.billing_summary().await {
        let badge = format_billing_badge(&billing);
        if !badge.is_empty() {
            println!("Billing: {badge}");
        }
    }
    Ok(())
}

async fn cmd_status(rt: &CliRuntime, cwd: &std::path::Path) -> ajelix_desktop_lib::error::Result<()> {
    let status = rt.auth_status().await?;
    println!("AjelixCode CLI v{}", env!("CARGO_PKG_VERSION"));
    println!("Workspace: {}", cwd.display());
    println!("Data dir:  {}", rt.storage.root().display());
    if status.signed_in {
        if let Some(acc) = status.account {
            let who = acc
                .email
                .as_deref()
                .or(acc.name.as_deref())
                .unwrap_or(&acc.subject);
            println!("Account:   {who}");
        }
        if let Some(billing) = rt.auth.billing_summary().await {
            let badge = format_billing_badge(&billing);
            if !badge.is_empty() {
                println!("Billing:   {badge}");
            }
        }
    } else {
        println!("Account:   Not signed in (run `ajelix login`)");
    }
    let providers = rt.list_providers();
    println!("Providers: {} custom/local", providers.len());
    let models = rt.models().await;
    println!("Models:    {} available", models.len());
    Ok(())
}

async fn cmd_mcp(rt: &CliRuntime, action: McpAction) -> ExitCode {
    use ajelix_desktop_lib::models::{McpManifest, McpTransport, SecretRef};
    use ajelix_desktop_lib::secrets::{KeyringSecrets, SecretStore};

    match action {
        McpAction::List => {
            let servers = rt.products.mcp().unwrap_or_default();
            if servers.is_empty() {
                println!("No MCP servers configured.");
                println!("Add a local app:  ajelix mcp add blender -- uvx blender-mcp");
                println!("Add a remote URL: ajelix mcp add my-server --url https://mcp.example.com/mcp");
                return ExitCode::SUCCESS;
            }
            for s in servers {
                let kind = match s.transport {
                    McpTransport::Stdio => "local (stdio)",
                    McpTransport::StreamableHttp => "remote (http)",
                };
                let target = match s.transport {
                    McpTransport::Stdio => {
                        let cmd = s.command.unwrap_or_default();
                        if s.args.is_empty() {
                            cmd
                        } else {
                            format!("{cmd} {}", s.args.join(" "))
                        }
                    }
                    McpTransport::StreamableHttp => s.url.unwrap_or_default(),
                };
                println!("  {:<20} {:<15} {}", s.name, kind, target);
            }
            ExitCode::SUCCESS
        }
        McpAction::Discover { connect } => {
            let existing = rt.products.mcp().unwrap_or_default();
            let items = ajelix_desktop_lib::mcp_discovery::discover_local_mcps(&existing);
            if let Some(target) = connect {
                let Some(found) = items.iter().find(|d| {
                    d.key.eq_ignore_ascii_case(&target) || d.name.eq_ignore_ascii_case(&target)
                }) else {
                    eprintln!("No detected MCP server matching '{target}'. Run `ajelix mcp discover` to list them.");
                    return ExitCode::from(1);
                };
                match ajelix_desktop_lib::mcp_discovery::import_discovered_mcp(
                    &rt.products,
                    &KeyringSecrets,
                    &found.key,
                ) {
                    Ok(saved) => {
                        println!("Connected '{}' ({}) — ready for Desktop and CLI.", saved.name, found.source);
                        return ExitCode::SUCCESS;
                    }
                    Err(e) => {
                        eprintln!("Failed to connect '{}': {e}", found.name);
                        return ExitCode::from(1);
                    }
                }
            }
            if items.is_empty() {
                println!("No local MCP servers detected.");
                return ExitCode::SUCCESS;
            }
            println!("Detected MCP servers on this machine:");
            for d in items {
                let badge = if d.already_added {
                    "added".to_string()
                } else if d.status == "imported" {
                    format!("from {}", d.source)
                } else {
                    d.status.clone()
                };
                println!("  {:<16} [{:<18}] {}", d.name, badge, d.description);
            }
            println!("\nConnect any in 1 command:  ajelix mcp discover --connect <name>");
            ExitCode::SUCCESS
        }
        McpAction::Add {
            name,
            url,
            token,
            env,
            cwd,
            command,
        } => {
            let clean_name = name.trim().to_string();
            if clean_name.is_empty() {
                eprintln!("Error: server name cannot be empty.");
                return ExitCode::from(1);
            }
            let (transport, cmd_bin, cmd_args, url_opt, headers, env_map, cwd_opt) =
                if let Some(raw_url) = url {
                    let mut headers = std::collections::BTreeMap::new();
                    if let Some(tok) = token.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                        let header_val = if tok.starts_with("Bearer ") || tok.starts_with("Basic ")
                        {
                            tok.to_string()
                        } else {
                            format!("Bearer {tok}")
                        };
                        let secret_ref = format!("mcp-header-{}", uuid::Uuid::new_v4());
                        if let Err(e) = KeyringSecrets.set(&secret_ref, &header_val) {
                            eprintln!("Error storing bearer token: {e}");
                            return ExitCode::from(1);
                        }
                        headers.insert("Authorization".to_string(), SecretRef { secret_ref });
                    }
                    (
                        McpTransport::StreamableHttp,
                        None,
                        Vec::new(),
                        Some(raw_url),
                        headers,
                        std::collections::BTreeMap::new(),
                        None,
                    )
                } else {
                    if command.is_empty() {
                        eprintln!("Error: provide a local command after `--` (e.g. `ajelix mcp add blender -- uvx blender-mcp`) or `--url <https://...>`.");
                        return ExitCode::from(1);
                    }
                    let mut env_map = std::collections::BTreeMap::new();
                    for item in env {
                        let Some((k, v)) = item.split_once('=') else {
                            eprintln!("Error: invalid --env '{item}', expected KEY=VALUE.");
                            return ExitCode::from(1);
                        };
                        let key = k.trim().to_string();
                        let val = v.trim();
                        let secret_ref = format!("mcp-env-{}-{key}", uuid::Uuid::new_v4());
                        if let Err(e) = KeyringSecrets.set(&secret_ref, val) {
                            eprintln!("Error storing env var '{key}': {e}");
                            return ExitCode::from(1);
                        }
                        env_map.insert(key, SecretRef { secret_ref });
                    }
                    let bin = command[0].clone();
                    let args = command[1..].to_vec();
                    (
                        McpTransport::Stdio,
                        Some(bin),
                        args,
                        None,
                        std::collections::BTreeMap::new(),
                        env_map,
                        cwd,
                    )
                };

            let manifest = McpManifest {
                id: String::new(),
                name: clean_name.clone(),
                transport,
                command: cmd_bin,
                args: cmd_args,
                env: env_map,
                cwd: cwd_opt,
                url: url_opt,
                headers,
                created_at: String::new(),
                updated_at: String::new(),
                extra: Default::default(),
            };
            match rt.products.save_mcp(manifest) {
                Ok(saved) => {
                    println!("Saved MCP server '{}' ({}).", saved.name, saved.id);
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("Failed to save MCP server: {e}");
                    ExitCode::from(1)
                }
            }
        }
        McpAction::Test { target } => {
            let servers = rt.products.mcp().unwrap_or_default();
            let Some(found) = servers
                .into_iter()
                .find(|s| s.id == target || s.name.eq_ignore_ascii_case(&target))
            else {
                eprintln!("MCP server '{target}' not found.");
                return ExitCode::from(1);
            };
            let svc = ajelix_desktop_lib::mcp::McpService::new(std::sync::Arc::new(KeyringSecrets));
            match svc.test(&found).await {
                Ok(res) => {
                    println!(
                        "OK — '{}' responded with {} tool(s):",
                        found.name,
                        res.tools.len()
                    );
                    for tool in res.tools {
                        let tname = tool
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("?");
                        println!("  - {tname}");
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("Test failed for '{}': {e}", found.name);
                    ExitCode::from(1)
                }
            }
        }
        McpAction::Remove { target } => {
            let servers = rt.products.mcp().unwrap_or_default();
            let Some(found) = servers
                .into_iter()
                .find(|s| s.id == target || s.name.eq_ignore_ascii_case(&target))
            else {
                eprintln!("MCP server '{target}' not found.");
                return ExitCode::from(1);
            };
            match rt.products.delete_mcp(&found.id) {
                Ok(()) => {
                    println!("Removed MCP server '{}'.", found.name);
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("Failed to remove MCP server: {e}");
                    ExitCode::from(1)
                }
            }
        }
    }
}
