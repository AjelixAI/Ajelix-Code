//! OS-level shell sandboxing and secret-hygiene enforcement.
//!
//! Built-in file tools enforce `FileTree` confinement, while shell execution
//! historically ran with full user privileges once approved. This module adds
//! defense-in-depth across platforms without external dependencies or admin
//! rights:
//!   - Sensitive credential environment variables are scrubbed in sandboxed runs
//!   - Explicit access to sensitive secret directories (`.ssh`, `.aws`, `.gnupg`,
//!     app data directory) is rejected pre-flight
//!   - Read-only mode blocks write redirections and destructive commands
//!   - Windows applies Win32 Job Object UI restrictions + process-count cap
//!   - macOS wraps execution in `sandbox-exec` (Seatbelt)
//!   - Linux scrubs sensitive environment variables and enforces pre-flight command/path validation

use crate::error::{error, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use tokio::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxPolicy {
    /// Read-only execution (Plan Mode and read-only subagents).
    ReadOnly,
    /// Writes confined to the project workspace and temp dir; credentials scrubbed.
    #[default]
    WorkspaceWrite,
    /// Full host access (requires explicit user approval).
    Unsandboxed,
}

impl SandboxPolicy {
    pub fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
            Self::Unsandboxed => "unsandboxed",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "read-only" | "readonly" => Self::ReadOnly,
            "unsandboxed" | "none" | "off" => Self::Unsandboxed,
            _ => Self::WorkspaceWrite,
        }
    }
}

/// Environment variables that hold API tokens or cloud credentials and must not
/// leak into sandboxed shell commands.
const SCRUBBED_ENV_KEYS: &[&str] = &[
    "AJELIX_API_KEY",
    "AJELIX_ACCESS_TOKEN",
    "AJELIX_REFRESH_TOKEN",
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "GEMINI_API_KEY",
    "OPENROUTER_API_KEY",
    "DEEPSEEK_API_KEY",
    "GROQ_API_KEY",
    "MISTRAL_API_KEY",
    "XAI_API_KEY",
    "GOOGLE_API_KEY",
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AZURE_CLIENT_SECRET",
    "HF_TOKEN",
    "NPM_TOKEN",
];

/// Sensitive path markers that a sandboxed workspace shell has no legitimate
/// reason to read or modify.
const SENSITIVE_PATH_MARKERS: &[&str] = &[
    "/.ssh",
    "\\.ssh",
    "/.aws",
    "\\.aws",
    "/.gnupg",
    "\\.gnupg",
    "com.ajelix.desktop",
    "ajelix_desktop_secrets",
];

/// Validate a shell command string against `policy` before spawning.
pub fn validate_command(
    policy: SandboxPolicy,
    command: &str,
    _workspace_root: Option<&Path>,
) -> Result<()> {
    if policy == SandboxPolicy::Unsandboxed {
        return Ok(());
    }
    let lower = command.to_ascii_lowercase();
    for marker in SENSITIVE_PATH_MARKERS {
        if lower.contains(marker) {
            // Installed plugin skills live under `com.ajelix.desktop/plugins/...`
            // and frequently ship helper scripts (e.g. `scripts/search.py`).
            // Allow read/exec access strictly inside `plugins/` with no `..`
            // traversal while keeping auth, secrets, and DB paths blocked.
            if *marker == "com.ajelix.desktop" && is_only_plugin_subpath(&lower) {
                continue;
            }
            return Err(error(format!(
                "sandbox ({}) blocked access to sensitive path '{marker}'",
                policy.label()
            )));
        }
    }

    if is_broad_filesystem_scan(&lower) {
        return Err(error(format!(
            "sandbox ({}) blocked recursive scan outside the project workspace; stay inside the workspace or use the exact Skill directory path",
            policy.label()
        )));
    }

    if policy == SandboxPolicy::ReadOnly {
        if contains_write_redirection(&lower) || contains_mutating_command(&lower) {
            return Err(error(
                "sandbox (read-only) blocked a mutating shell command; switch to Code mode or request approval to modify files",
            ));
        }
    }
    Ok(())
}

/// Returns `true` only when every occurrence of `com.ajelix.desktop` in the
/// lowercased command points into a `plugins/` or `skills/` subdirectory (either
/// directly or under `workspaces/<id>/`) and the command contains no `..` path
/// traversal.
fn is_only_plugin_subpath(lower: &str) -> bool {
    if lower.contains("..") {
        return false;
    }
    const MARKER: &str = "com.ajelix.desktop";
    let mut rest = lower;
    let mut seen = false;
    while let Some(idx) = rest.find(MARKER) {
        seen = true;
        let after = &rest[idx + MARKER.len()..];
        let norm = after.replace('\\', "/");
        let allowed = if norm.starts_with("/plugins/") || norm.starts_with("/skills/") {
            true
        } else if let Some(after_ws) = norm.strip_prefix("/workspaces/") {
            // Expect `<workspace_id>/plugins/...` or `<workspace_id>/skills/...`
            if let Some(slash) = after_ws.find('/') {
                let ws_id = &after_ws[..slash];
                let sub = &after_ws[slash..];
                !ws_id.is_empty() && (sub.starts_with("/plugins/") || sub.starts_with("/skills/"))
            } else {
                false
            }
        } else {
            false
        };
        if !allowed {
            return false;
        }
        rest = after;
    }
    seen
}

/// Reject recursive scans of the entire user home directory or drive root
/// (`dir /s ... %userprofile%`, `dir /s ... c:\`, `find ~`, `find /`), which
/// hang for minutes and walk outside the workspace.
fn is_broad_filesystem_scan(lower: &str) -> bool {
    let is_recursive_dir = lower.contains("dir ") && lower.contains("/s");
    if is_recursive_dir
        && (lower.contains("%userprofile%")
            || lower.contains("%localappdata%")
            || lower.contains("%appdata%")
            || lower.contains("c:\\\"")
            || lower.contains("c:\\ ")
            || lower.ends_with("c:\\"))
    {
        return true;
    }
    lower.starts_with("find ~")
        || lower.starts_with("find / ")
        || lower.contains("&& find ~")
        || lower.contains("; find ~")
}

fn contains_write_redirection(lower: &str) -> bool {
    // Allow harmless stderr-to-null/stdout patterns (`2>nul`, `2>&1`, `>/dev/null`),
    // block other `>` or `>>` file writes.
    let stripped = lower
        .replace("2>&1", " ")
        .replace("2>nul", " ")
        .replace(">nul", " ")
        .replace("2>/dev/null", " ")
        .replace(">/dev/null", " ");
    stripped.contains('>')
}

fn contains_mutating_command(lower: &str) -> bool {
    const MUTATORS: &[&str] = &[
        "rm ",
        "rmdir ",
        "del ",
        "erase ",
        "mv ",
        "move ",
        "cp ",
        "copy ",
        "xcopy ",
        "robocopy ",
        "mkdir ",
        "touch ",
        "chmod ",
        "chown ",
        "set-content",
        "add-content",
        "out-file",
        "remove-item",
        "new-item",
        "git commit",
        "git push",
        "git reset",
        "git checkout",
        "git clean",
        "npm install",
        "pip install",
        "cargo publish",
    ];
    let padded = format!(" {lower} ");
    MUTATORS.iter().any(|m| {
        padded.contains(&format!(" {m}"))
            || padded.contains(&format!(";{m}"))
            || padded.contains(&format!("&&{m}"))
            || padded.contains(&format!("|{m}"))
    })
}

/// Remove credential environment variables from a sandboxed child process.
pub fn scrub_environment(command: &mut Command, policy: SandboxPolicy) {
    if policy == SandboxPolicy::Unsandboxed {
        return;
    }
    for key in SCRUBBED_ENV_KEYS {
        command.env_remove(key);
    }
}

/// Apply Windows Job Object sandbox restrictions (UI isolation + process cap to
/// prevent fork bombs and cross-session UI/clipboard hijacking) to an already
/// created Win32 Job handle. Safe to call for standard non-admin users.
#[cfg(windows)]
pub fn harden_windows_job_object(
    job: windows_sys::Win32::Foundation::HANDLE,
    policy: SandboxPolicy,
) {
    if policy == SandboxPolicy::Unsandboxed || job.is_null() {
        return;
    }
    use windows_sys::Win32::System::JobObjects::{
        JobObjectBasicLimitInformation, JobObjectBasicUIRestrictions, SetInformationJobObject,
        JOBOBJECT_BASIC_LIMIT_INFORMATION, JOBOBJECT_BASIC_UI_RESTRICTIONS,
        JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_UILIMIT_DESKTOP,
        JOB_OBJECT_UILIMIT_DISPLAYSETTINGS, JOB_OBJECT_UILIMIT_EXITWINDOWS,
        JOB_OBJECT_UILIMIT_GLOBALATOMS, JOB_OBJECT_UILIMIT_HANDLES,
        JOB_OBJECT_UILIMIT_READCLIPBOARD, JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS,
        JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
    };
    unsafe {
        let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
            UIRestrictionsClass: JOB_OBJECT_UILIMIT_HANDLES
                | JOB_OBJECT_UILIMIT_READCLIPBOARD
                | JOB_OBJECT_UILIMIT_WRITECLIPBOARD
                | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
                | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
                | JOB_OBJECT_UILIMIT_GLOBALATOMS
                | JOB_OBJECT_UILIMIT_DESKTOP
                | JOB_OBJECT_UILIMIT_EXITWINDOWS,
        };
        let _ = SetInformationJobObject(
            job,
            JobObjectBasicUIRestrictions,
            (&ui as *const JOBOBJECT_BASIC_UI_RESTRICTIONS).cast(),
            std::mem::size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32,
        );

        let mut limits: JOBOBJECT_BASIC_LIMIT_INFORMATION = std::mem::zeroed();
        limits.LimitFlags = JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        limits.ActiveProcessLimit = 64;
        let _ = SetInformationJobObject(
            job,
            JobObjectBasicLimitInformation,
            (&limits as *const JOBOBJECT_BASIC_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_BASIC_LIMIT_INFORMATION>() as u32,
        );
    }
}

/// Build a macOS Seatbelt profile for `sandbox-exec` (used on macOS builds).
#[cfg(target_os = "macos")]
pub fn macos_seatbelt_profile(workspace_root: Option<&Path>, policy: SandboxPolicy) -> String {
    let mut profile = String::from("(version 1)\n(allow default)\n(deny file-write*)\n");
    if let Ok(home) = std::env::var("HOME") {
        let escaped = home.replace('\\', "\\\\").replace('"', "\\\"");
        profile.push_str(&format!(
            "(deny file-read* (subpath \"{escaped}/.ssh\") (subpath \"{escaped}/.aws\") (subpath \"{escaped}/.gnupg\") (subpath \"{escaped}/Library/Application Support/com.ajelix.desktop\"))\n"
        ));
    }
    if policy == SandboxPolicy::WorkspaceWrite {
        profile.push_str("(allow file-write* (subpath \"/tmp\") (subpath \"/private/tmp\") (subpath \"/dev\"))\n");
        if let Some(root) = workspace_root {
            let escaped = root.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
            profile.push_str(&format!("(allow file-write* (subpath \"{escaped}\"))\n"));
        }
    }
    profile
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_write_blocks_sensitive_credential_paths() {
        assert!(validate_command(SandboxPolicy::WorkspaceWrite, "cat ~/.ssh/id_rsa", None).is_err());
        assert!(validate_command(
            SandboxPolicy::WorkspaceWrite,
            r"type %APPDATA%\com.ajelix.desktop\auth.json",
            None
        )
        .is_err());
        assert!(validate_command(
            SandboxPolicy::WorkspaceWrite,
            r"type %APPDATA%\com.ajelix.desktop\plugins\..\auth.json",
            None
        )
        .is_err());
        assert!(validate_command(
            SandboxPolicy::WorkspaceWrite,
            r#"python "C:\Users\alice\AppData\Roaming\com.ajelix.desktop\workspaces\default\plugins\ui-ux-pro-max\scripts\search.py" "saas""#,
            None
        )
        .is_ok());
        assert!(validate_command(
            SandboxPolicy::WorkspaceWrite,
            r#"python "C:\Users\alice\AppData\Roaming\com.ajelix.desktop\workspaces\default\skills\abc\scripts\run.py""#,
            None
        )
        .is_ok());
        assert!(validate_command(
            SandboxPolicy::WorkspaceWrite,
            r"type %APPDATA%\com.ajelix.desktop\workspaces\default\mcp.json",
            None
        )
        .is_err());
        assert!(validate_command(
            SandboxPolicy::WorkspaceWrite,
            r#"dir /s /b /a "%USERPROFILE%" 2>nul | findstr /I "ui-ux-pro-max""#,
            None
        )
        .is_err());
        assert!(validate_command(SandboxPolicy::WorkspaceWrite, "cargo test", None).is_ok());
    }

    #[test]
    fn read_only_blocks_writes_and_allows_inspections() {
        assert!(validate_command(SandboxPolicy::ReadOnly, "echo hi > out.txt", None).is_err());
        assert!(validate_command(SandboxPolicy::ReadOnly, "rm -rf dist", None).is_err());
        assert!(validate_command(SandboxPolicy::ReadOnly, "git status 2>nul", None).is_ok());
        assert!(validate_command(SandboxPolicy::ReadOnly, "rg TODO src/", None).is_ok());
    }

    #[test]
    fn unsandboxed_permits_explicit_commands() {
        assert!(validate_command(SandboxPolicy::Unsandboxed, "git push origin main", None).is_ok());
    }
}
