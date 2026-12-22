mod daemon;
mod oneshot;
mod runtime;
mod tui;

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
            cmd_playbook(&rt, &cwd, action, cli.model, cli.agent, normalize_mode(&cli.mode)).await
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
            };
            match oneshot::run_oneshot(&rt, &cwd, opts).await {
                Ok(code) => ExitCode::from(code as u8),
                Err(e) => {
                    eprintln!("Error: {e}");
                    ExitCode::from(1)
                }
            }
        }
        Some(Commands::Daemon { yes }) => match daemon::run_daemon(&rt, &cwd, yes).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("Daemon error: {e}");
                ExitCode::from(1)
            }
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

fn base64_encode(input: &[u8]) -> String {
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

pub(crate) async fn run_interactive_login(
    rt: &CliRuntime,
    allow_empty_cancel: bool,
) -> ajelix_desktop_lib::error::Result<ajelix_desktop_lib::auth::Account> {
    let mut pending = rt.auth.begin_sign_in().await.map_err(|e| {
        ajelix_desktop_lib::error::error(e.to_string())
    })?;
    let auth_url = pending.authorization_url().to_string();
    let expected_state = pending.expected_state().to_string();
    let headless = ajelix_desktop_lib::auth::is_headless_or_ssh();

    if !headless {
        println!("Opening browser to sign in to Ajelix Cloud…");
        let opened = ajelix_desktop_lib::auth::try_open_browser(auth_url.clone()).await;
        if !opened {
            println!("Could not launch a local browser automatically.");
        }
        println!("\nIf the browser did not open, open this URL:\n");
        println!("{auth_url}\n");
        println!("Waiting for sign-in callback (or paste the redirected http://127.0.0.1:45871/callback?... URL and press Enter):");
    } else {
        copy_via_osc52(&auth_url);
        println!("\nAjelix Cloud Sign-In (SSH / headless mode)\n");
        println!("1. Open this URL in your local browser (also sent to your clipboard via OSC 52):\n");
        println!("{auth_url}\n");
        println!("2. After sign-in, your browser redirects to http://127.0.0.1:45871/callback?code=...");
        println!("   (\"Can't reach this page\" is expected — copy the full URL from your browser's address bar.)");
        if allow_empty_cancel {
            println!("   Press Enter on an empty line to cancel and return to TUI.\n");
        } else {
            println!();
        }
        print!("Callback URL: ");
        let _ = io::Write::flush(&mut io::stdout());
    }

    let (code_tx, mut code_rx) = tokio::sync::mpsc::channel::<std::result::Result<String, String>>(2);

    // 1. Race loopback listener (catches local browser OR `ssh -L 45871:127.0.0.1:45871`)
    if let Some(listener) = pending.take_listener() {
        let tx = code_tx.clone();
        let state = expected_state.clone();
        tokio::spawn(async move {
            match ajelix_desktop_lib::auth::wait_for_callback_code(listener, state).await {
                Ok(code) => {
                    let _ = tx.send(Ok(code)).await;
                }
                Err(e) => {
                    let _ = tx.send(Err(e.to_string())).await;
                }
            }
        });
    }

    // 2. Race stdin callback URL paste
    {
        let tx = code_tx.clone();
        let state = expected_state.clone();
        std::thread::spawn(move || {
            let stdin = io::stdin();
            let mut line = String::new();
            loop {
                line.clear();
                match stdin.read_line(&mut line) {
                    Ok(0) => {
                        let _ = tx.blocking_send(Err("sign-in cancelled".to_string()));
                        break;
                    }
                    Ok(_) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            if allow_empty_cancel {
                                let _ = tx.blocking_send(Err("sign-in cancelled".to_string()));
                                break;
                            }
                            continue;
                        }
                        match ajelix_desktop_lib::auth::extract_code_from_callback_url(
                            trimmed, &state,
                        ) {
                            Ok(code) => {
                                let _ = tx.blocking_send(Ok(code));
                                break;
                            }
                            Err(e) => {
                                eprintln!("Invalid callback URL: {e}");
                                print!("Callback URL: ");
                                let _ = io::Write::flush(&mut io::stdout());
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
        });
    }

    let code = match code_rx.recv().await {
        Some(Ok(code)) => code,
        Some(Err(err)) => return Err(ajelix_desktop_lib::error::error(err)),
        None => return Err(ajelix_desktop_lib::error::error("sign-in cancelled")),
    };

    rt.auth
        .complete_sign_in_with_code(pending, code)
        .await
        .map_err(|e| ajelix_desktop_lib::error::error(e.to_string()))
}

async fn cmd_update() -> ExitCode {
    println!("Updating AjelixCode CLI (current v{})…", env!("CARGO_PKG_VERSION"));
    #[cfg(windows)]
    let status = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            "irm https://console.ajelix.com/install.ps1 | iex",
        ])
        .status();
    #[cfg(not(windows))]
    let status = std::process::Command::new("sh")
        .args(["-c", "curl -fsSL https://console.ajelix.com/install.sh | sh"])
        .status();

    match status {
        Ok(s) if s.success() => ExitCode::SUCCESS,
        Ok(s) => {
            eprintln!("Update exited with status {s}.");
            ExitCode::from(1)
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

    println!("\nSign in to Ajelix Cloud\n");
    println!("  1. Open:  {}?code={}", dev.verification_uri, dev.user_code);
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

async fn cmd_login(rt: &CliRuntime, force_device: bool) -> ajelix_desktop_lib::error::Result<()> {
    let account = if force_device || ajelix_desktop_lib::auth::is_headless_or_ssh() {
        run_device_login_cli(rt).await?
    } else {
        run_interactive_login(rt, false).await?
    };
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
