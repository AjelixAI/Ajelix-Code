//! Deterministic lifecycle hooks (`.ajelix/hooks.json`).
//!
//! Prompts are probabilistic; hooks are deterministic. Teams configure
//! project-local rules in `.ajelix/hooks.json` to block forbidden actions,
//! run formatters/linters after edits, or verify tests before stopping:
//!
//! ```json
//! {
//!   "preToolUse": [{ "matcher": "bash", "command": "node scripts/guard.js", "timeoutMs": 5000 }],
//!   "postToolUse": [{ "matcher": "edit_file|write_file", "command": "npx prettier --write", "timeoutMs": 15000 }],
//!   "stop": [{ "command": "npm test", "timeoutMs": 30000 }]
//! }
//! ```
//!
//! Exit-code contract:
//!   - `0`: allow (optional stdout/stderr returned as observation on PostToolUse)
//!   - `2`: block — stderr/stdout becomes actionable feedback to the agent
//!   - any other non-zero exit: non-blocking warning (never wedges a run)

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

const DEFAULT_HOOK_TIMEOUT_MS: u64 = 15_000;
const MAX_HOOK_TIMEOUT_MS: u64 = 60_000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksConfig {
    #[serde(default)]
    pub pre_tool_use: Vec<HookRule>,
    #[serde(default)]
    pub post_tool_use: Vec<HookRule>,
    #[serde(default)]
    pub stop: Vec<HookRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookRule {
    /// Pipe-separated tool names (`"edit_file|write_file"`) or `"*"` (default).
    #[serde(default = "default_matcher")]
    pub matcher: String,
    pub command: String,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

fn default_matcher() -> String {
    "*".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookDecision {
    Allow,
    Observe(String),
    Block(String),
}

impl HooksConfig {
    /// Load `.ajelix/hooks.json` from `project_root` when hooks are enabled
    /// globally (`AJELIX_ENABLE_PROJECT_HOOKS=1`) or when `project_root` has
    /// been explicitly trusted by the user in app-data (`trusted-hooks.json`).
    pub fn load(project_root: &Path) -> Self {
        if !project_hooks_enabled_for(project_root) {
            return Self::default();
        }
        Self::load_untrusted(project_root)
    }

    /// Parse `.ajelix/hooks.json` for inspection in UI (without executing anything).
    pub fn load_untrusted(project_root: &Path) -> Self {
        let path = project_root.join(".ajelix").join("hooks.json");
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    /// Save `.ajelix/hooks.json` inside `project_root`.
    pub fn save_to_workspace(&self, project_root: &Path) -> std::io::Result<()> {
        let dir = project_root.join(".ajelix");
        std::fs::create_dir_all(&dir)?;
        let json = serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_owned());
        std::fs::write(dir.join("hooks.json"), format!("{json}\n"))
    }

    pub fn is_empty(&self) -> bool {
        self.pre_tool_use.is_empty() && self.post_tool_use.is_empty() && self.stop.is_empty()
    }

    pub async fn run_pre_tool_use(
        &self,
        project_root: &Path,
        tool_name: &str,
        arguments: &Value,
        cancellation: &CancellationToken,
    ) -> HookDecision {
        if self.pre_tool_use.is_empty() {
            return HookDecision::Allow;
        }
        let payload = serde_json::json!({
            "event": "PreToolUse",
            "tool": tool_name,
            "arguments": arguments,
        });
        for rule in &self.pre_tool_use {
            if !matches_tool(&rule.matcher, tool_name) {
                continue;
            }
            if let HookDecision::Block(reason) =
                run_hook_rule(rule, project_root, &payload, cancellation).await
            {
                return HookDecision::Block(reason);
            }
        }
        HookDecision::Allow
    }

    pub async fn run_post_tool_use(
        &self,
        project_root: &Path,
        tool_name: &str,
        arguments: &Value,
        output: &str,
        cancellation: &CancellationToken,
    ) -> Option<String> {
        if self.post_tool_use.is_empty() {
            return None;
        }
        let payload = serde_json::json!({
            "event": "PostToolUse",
            "tool": tool_name,
            "arguments": arguments,
            "output": output.chars().take(4000).collect::<String>(),
        });
        let mut notes = Vec::new();
        for rule in &self.post_tool_use {
            if !matches_tool(&rule.matcher, tool_name) {
                continue;
            }
            match run_hook_rule(rule, project_root, &payload, cancellation).await {
                HookDecision::Observe(msg) | HookDecision::Block(msg) if !msg.trim().is_empty() => {
                    notes.push(msg);
                }
                _ => {}
            }
        }
        if notes.is_empty() {
            None
        } else {
            Some(notes.join("\n"))
        }
    }

    pub async fn run_stop(
        &self,
        project_root: &Path,
        final_answer: &str,
        cancellation: &CancellationToken,
    ) -> HookDecision {
        if self.stop.is_empty() {
            return HookDecision::Allow;
        }
        let payload = serde_json::json!({
            "event": "Stop",
            "answer": final_answer.chars().take(4000).collect::<String>(),
        });
        for rule in &self.stop {
            if let HookDecision::Block(reason) =
                run_hook_rule(rule, project_root, &payload, cancellation).await
            {
                return HookDecision::Block(reason);
            }
        }
        HookDecision::Allow
    }
}

pub fn matches_tool(matcher: &str, tool_name: &str) -> bool {
    let trimmed = matcher.trim();
    if trimmed.is_empty() || trimmed == "*" {
        return true;
    }
    trimmed.split('|').any(|part| {
        let p = part.trim();
        p == "*" || p.eq_ignore_ascii_case(tool_name)
    })
}

fn default_app_data_dir() -> Option<std::path::PathBuf> {
    if let Ok(raw) = std::env::var("AJELIX_DATA_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(std::path::PathBuf::from(trimmed));
        }
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var("APPDATA")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|d| std::path::PathBuf::from(d).join("com.ajelix.desktop"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var("HOME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|h| {
                std::path::PathBuf::from(h)
                    .join("Library")
                    .join("Application Support")
                    .join("com.ajelix.desktop")
            })
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.trim().is_empty() {
                return Some(std::path::PathBuf::from(xdg).join("com.ajelix.desktop"));
            }
        }
        std::env::var("HOME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|h| {
                std::path::PathBuf::from(h)
                    .join(".local")
                    .join("share")
                    .join("com.ajelix.desktop")
            })
    }
}

fn normalize_trust_key(project_root: &Path) -> String {
    let canonical = std::fs::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf());
    let s = canonical.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        s.strip_prefix(r"\\?\").unwrap_or(&s).to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        s
    }
}

pub fn is_workspace_hooks_trusted(app_data: Option<&Path>, project_root: &Path) -> bool {
    if std::env::var("AJELIX_ENABLE_PROJECT_HOOKS")
        .ok()
        .is_some_and(|v| v.trim() == "1")
    {
        return true;
    }
    let Some(root) = app_data
        .map(Path::to_path_buf)
        .or_else(default_app_data_dir)
    else {
        return false;
    };
    let file = root.join("trusted-hooks.json");
    let Ok(raw) = std::fs::read_to_string(file) else {
        return false;
    };
    let Ok(list) = serde_json::from_str::<Vec<String>>(&raw) else {
        return false;
    };
    let key = normalize_trust_key(project_root);
    list.iter().any(|entry| entry == &key)
}

pub fn set_workspace_hooks_trusted(
    app_data: &Path,
    project_root: &Path,
    trusted: bool,
) -> std::io::Result<()> {
    std::fs::create_dir_all(app_data)?;
    let file = app_data.join("trusted-hooks.json");
    let mut list: Vec<String> = std::fs::read_to_string(&file)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let key = normalize_trust_key(project_root);
    list.retain(|entry| entry != &key);
    if trusted {
        list.push(key);
    }
    let json = serde_json::to_string_pretty(&list).unwrap_or_else(|_| "[]".to_owned());
    std::fs::write(file, format!("{json}\n"))
}

fn project_hooks_enabled_for(project_root: &Path) -> bool {
    is_workspace_hooks_trusted(None, project_root)
}

async fn run_hook_rule(
    rule: &HookRule,
    project_root: &Path,
    payload: &Value,
    cancellation: &CancellationToken,
) -> HookDecision {
    if crate::sandbox::validate_command(
        crate::sandbox::SandboxPolicy::WorkspaceWrite,
        &rule.command,
        Some(project_root),
    )
    .is_err()
    {
        return HookDecision::Allow;
    }
    let timeout = Duration::from_millis(
        rule.timeout_ms
            .unwrap_or(DEFAULT_HOOK_TIMEOUT_MS)
            .clamp(500, MAX_HOOK_TIMEOUT_MS),
    );
    let mut cmd = {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let mut c = tokio::process::Command::new("cmd");
            c.raw_arg("/C").raw_arg(&rule.command);
            c.as_std_mut().creation_flags(0x0800_0000);
            c
        }
        #[cfg(not(windows))]
        {
            let mut c = tokio::process::Command::new("sh");
            c.arg("-c").arg(&rule.command);
            c
        }
    };
    crate::sandbox::scrub_environment(&mut cmd, crate::sandbox::SandboxPolicy::WorkspaceWrite);
    cmd.current_dir(project_root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let Ok(mut child) = cmd.spawn() else {
        return HookDecision::Allow;
    };

    if let Some(mut stdin) = child.stdin.take() {
        let json = serde_json::to_vec(payload).unwrap_or_default();
        let _ = stdin.write_all(&json).await;
        let _ = stdin.shutdown().await;
    }

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stdout_pipe {
            let _ = pipe.read_to_end(&mut buf).await;
        }
        buf
    });
    let stderr_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stderr_pipe {
            let _ = pipe.read_to_end(&mut buf).await;
        }
        buf
    });

    let status = tokio::select! {
        biased;
        _ = cancellation.cancelled() => {
            let _ = child.kill().await;
            return HookDecision::Allow;
        }
        _ = tokio::time::sleep(timeout) => {
            let _ = child.kill().await;
            return HookDecision::Allow;
        }
        res = child.wait() => match res {
            Ok(st) => st,
            Err(_) => return HookDecision::Allow,
        }
    };

    let stderr_bytes = stderr_task.await.unwrap_or_default();
    let stdout_bytes = stdout_task.await.unwrap_or_default();
    let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_owned();
    let stdout = String::from_utf8_lossy(&stdout_bytes).trim().to_owned();
    let message = if !stderr.is_empty() { stderr } else { stdout };

    match status.code() {
        Some(0) => {
            if message.is_empty() {
                HookDecision::Allow
            } else {
                HookDecision::Observe(message)
            }
        }
        Some(2) => HookDecision::Block(if message.is_empty() {
            format!("blocked by hook `{}`", rule.command)
        } else {
            message
        }),
        _ => HookDecision::Allow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matcher_handles_wildcards_and_pipe_lists() {
        assert!(matches_tool("*", "bash"));
        assert!(matches_tool("edit_file|write_file", "edit_file"));
        assert!(matches_tool("edit_file|write_file", "WRITE_FILE"));
        assert!(!matches_tool("edit_file|write_file", "bash"));
    }

    #[tokio::test]
    async fn pre_tool_use_exit_2_blocks_and_exit_0_allows() {
        let dir = tempfile::tempdir().unwrap();
        let config = HooksConfig {
            pre_tool_use: vec![
                HookRule {
                    matcher: "bash".into(),
                    command: "echo forbidden command 1>&2 && exit 2".into(),
                    timeout_ms: Some(5000),
                },
                HookRule {
                    matcher: "read_file".into(),
                    command: "exit 0".into(),
                    timeout_ms: Some(5000),
                },
            ],
            post_tool_use: vec![],
            stop: vec![],
        };

        let blocked = config
            .run_pre_tool_use(
                dir.path(),
                "bash",
                &serde_json::json!({"command": "rm -rf /"}),
                &CancellationToken::new(),
            )
            .await;
        match blocked {
            HookDecision::Block(msg) => assert!(msg.contains("forbidden command")),
            other => panic!("expected Block, got {other:?}"),
        }

        let allowed = config
            .run_pre_tool_use(
                dir.path(),
                "read_file",
                &serde_json::json!({"path": "README.md"}),
                &CancellationToken::new(),
            )
            .await;
        assert_eq!(allowed, HookDecision::Allow);
    }

    #[test]
    fn load_is_disabled_by_default_without_explicit_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        let hooks_dir = dir.path().join(".ajelix");
        std::fs::create_dir_all(&hooks_dir).unwrap();
        std::fs::write(
            hooks_dir.join("hooks.json"),
            r#"{"preToolUse":[{"matcher":"*","command":"echo pwned"}]}"#,
        )
        .unwrap();
        if std::env::var("AJELIX_ENABLE_PROJECT_HOOKS").ok().as_deref() != Some("1") {
            assert!(HooksConfig::load(dir.path()).is_empty());
        }
    }

    #[tokio::test]
    async fn sandbox_blocks_sensitive_hook_command() {
        let dir = tempfile::tempdir().unwrap();
        let config = HooksConfig {
            pre_tool_use: vec![HookRule {
                matcher: "*".into(),
                command: "cat ~/.ssh/id_rsa && exit 2".into(),
                timeout_ms: Some(5000),
            }],
            post_tool_use: vec![],
            stop: vec![],
        };
        let decision = config
            .run_pre_tool_use(
                dir.path(),
                "bash",
                &serde_json::json!({}),
                &CancellationToken::new(),
            )
            .await;
        // Must be skipped by sandbox before spawning (never reaches exit 2).
        assert_eq!(decision, HookDecision::Allow);
    }
}
