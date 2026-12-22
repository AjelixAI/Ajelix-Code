//! Advanced CLI/TUI workflows:
//! - `@file` / `@image` / `@pdf` context & vision pre-attachment
//! - Cross-platform clipboard screenshot capture (`Alt+V`)
//! - Custom project & personal slash commands (`.ajelix/commands/*.md`, `.claude/commands/*.md`)
//! - Parallel isolated Git worktrees (`ajelix -w <name>` / `/worktree`)

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use ajelix_desktop_lib::engine_host::AttachedFile;

#[derive(Debug, Clone)]
pub struct PendingAttachment {
    pub label: String,
    pub file: AttachedFile,
}

#[derive(Debug, Clone)]
pub struct CustomSlashCommand {
    pub trigger: String,     // e.g. "/deploy"
    pub description: String, // 1-line summary shown in palette
    pub template: String,    // raw prompt body
}

#[derive(Debug, Clone)]
pub struct WorktreeEntry {
    pub path: PathBuf,
    pub branch: String,
    pub head_short: String,
    pub is_current: bool,
}

fn infer_mime(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "pdf" => Some("application/pdf"),
        "zip" => Some("application/zip"),
        "gz" | "tgz" => Some("application/gzip"),
        _ => None,
    }
}

/// Build an `AttachedFile` for a path inside or outside `cwd`.
pub fn build_attachment_for_path(
    raw_path: &str,
    cwd: &Path,
) -> std::result::Result<PendingAttachment, String> {
    let cleaned = raw_path
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .trim_end_matches([',', ';', ')', ']']);
    if cleaned.is_empty() {
        return Err("empty file path".to_string());
    }
    let candidate = Path::new(cleaned);
    let resolved = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        cwd.join(candidate)
    };
    let meta = std::fs::metadata(&resolved)
        .map_err(|_| format!("file not found: {}", resolved.display()))?;
    if !meta.is_file() {
        return Err(format!("not a file: {}", resolved.display()));
    }

    let canon_cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let canon_file = std::fs::canonicalize(&resolved).unwrap_or_else(|_| resolved.clone());
    let mime = infer_mime(&canon_file).map(str::to_string);
    let file_name = canon_file
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment")
        .to_string();

    // Workspace-relative path: let `EngineHost` resolve directly without duplicating bytes in RAM.
    if let Ok(rel) = canon_file.strip_prefix(&canon_cwd) {
        let rel_norm = rel.to_string_lossy().replace('\\', "/");
        if !rel_norm.is_empty() {
            return Ok(PendingAttachment {
                label: rel_norm.clone(),
                file: AttachedFile {
                    name: Some(file_name),
                    path: Some(rel_norm),
                    data: None,
                    media_type: mime.clone(),
                    content_type: mime,
                },
            });
        }
    }

    // External file outside workspace: inline up to 12 MB for images or 256 KB for text.
    let is_image = mime.as_deref().is_some_and(|m| m.starts_with("image/"));
    let max_bytes: u64 = if is_image { 12 * 1024 * 1024 } else { 256 * 1024 };
    if meta.len() > max_bytes {
        return Err(format!(
            "{} is too large to inline from outside workspace ({} KB > {} KB)",
            file_name,
            meta.len() / 1024,
            max_bytes / 1024
        ));
    }
    let bytes = std::fs::read(&canon_file).map_err(|e| e.to_string())?;
    let effective_mime = mime.unwrap_or_else(|| "text/plain".to_string());
    let b64 = crate::base64_encode(&bytes);
    let data_url = format!("data:{effective_mime};base64,{b64}");
    Ok(PendingAttachment {
        label: file_name.clone(),
        file: AttachedFile {
            name: Some(file_name),
            path: None,
            data: Some(data_url),
            media_type: Some(effective_mime.clone()),
            content_type: Some(effective_mime),
        },
    })
}

/// Scans a prompt for `@path` tokens that match real files on disk and attaches
/// them automatically (deduplicated, up to 10 attachments) so `@src/app.rs` and
/// `@bug.png` arrive pre-hydrated in 0 extra tool round-trips.
pub fn extract_prompt_attachments(prompt: &str, cwd: &Path) -> Vec<AttachedFile> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw_tok in prompt.split_whitespace() {
        let Some(after_at) = raw_tok.strip_prefix('@') else {
            continue;
        };
        let trimmed = after_at.trim_end_matches([',', '.', ';', ':', ')', ']', '?', '!']);
        if trimmed.is_empty() || trimmed.contains('@') {
            continue;
        }
        if let Ok(att) = build_attachment_for_path(trimmed, cwd) {
            if seen.insert(att.label.clone()) {
                out.push(att.file);
                if out.len() >= 10 {
                    break;
                }
            }
        }
    }
    out
}

/// Captures a PNG image directly from the system clipboard (`Alt+V` in TUI).
pub fn capture_clipboard_image() -> std::result::Result<PendingAttachment, String> {
    let png_bytes = read_clipboard_png_bytes()?;
    if png_bytes.is_empty() {
        return Err("Clipboard does not contain an image".to_string());
    }
    if png_bytes.len() > 12 * 1024 * 1024 {
        return Err("Clipboard image exceeds 12 MB limit".to_string());
    }
    let stamp = chrono::Local::now().format("%H%M%S");
    let name = format!("clipboard-{stamp}.png");
    let b64 = crate::base64_encode(&png_bytes);
    let data_url = format!("data:image/png;base64,{b64}");
    Ok(PendingAttachment {
        label: name.clone(),
        file: AttachedFile {
            name: Some(name),
            path: None,
            data: Some(data_url),
            media_type: Some("image/png".to_string()),
            content_type: Some("image/png".to_string()),
        },
    })
}

#[cfg(target_os = "windows")]
fn read_clipboard_png_bytes() -> std::result::Result<Vec<u8>, String> {
    let tmp = std::env::temp_dir().join(format!("ajelix-clip-{}.png", uuid::Uuid::new_v4()));
    let escaped = tmp.to_string_lossy().replace('\'', "''");
    let script = format!(
        "Add-Type -AssemblyName System.Windows.Forms; \
         Add-Type -AssemblyName System.Drawing; \
         $img = [System.Windows.Forms.Clipboard]::GetImage(); \
         if ($null -eq $img) {{ exit 3 }}; \
         $img.Save('{escaped}', [System.Drawing.Imaging.ImageFormat]::Png); \
         $img.Dispose()"
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-STA", "-Command", &script])
        .output()
        .map_err(|e| format!("PowerShell clipboard error: {e}"))?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err("No image in clipboard (copy a screenshot first)".to_string());
    }
    let bytes = std::fs::read(&tmp).map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&tmp);
    bytes
}

#[cfg(target_os = "linux")]
fn read_clipboard_png_bytes() -> std::result::Result<Vec<u8>, String> {
    if let Ok(out) = Command::new("wl-paste")
        .args(["--no-newline", "--type", "image/png"])
        .output()
    {
        if out.status.success() && !out.stdout.is_empty() {
            return Ok(out.stdout);
        }
    }
    if let Ok(out) = Command::new("xclip")
        .args(["-selection", "clipboard", "-t", "image/png", "-o"])
        .output()
    {
        if out.status.success() && !out.stdout.is_empty() {
            return Ok(out.stdout);
        }
    }
    Err("No clipboard image found (over SSH, save the image and type `@path/to/image.png`)".to_string())
}

#[cfg(target_os = "macos")]
fn read_clipboard_png_bytes() -> std::result::Result<Vec<u8>, String> {
    let tmp = std::env::temp_dir().join(format!("ajelix-clip-{}.png", uuid::Uuid::new_v4()));
    if let Ok(st) = Command::new("pngpaste").arg(&tmp).status() {
        if st.success() {
            let bytes = std::fs::read(&tmp).map_err(|e| e.to_string());
            let _ = std::fs::remove_file(&tmp);
            return bytes;
        }
    }
    let apple = format!(
        "set theFile to POSIX file \"{}\"\n\
         try\n\
           set pngData to the clipboard as «class PNGf»\n\
           set fp to open for access theFile with write permission\n\
           set eof fp to 0\n\
           write pngData to fp\n\
           close access fp\n\
         on error\n\
           error number 1\n\
         end try",
        tmp.display()
    );
    let out = Command::new("osascript").args(["-e", &apple]).output();
    if out.is_ok_and(|o| o.status.success()) && tmp.exists() {
        let bytes = std::fs::read(&tmp).map_err(|e| e.to_string());
        let _ = std::fs::remove_file(&tmp);
        return bytes;
    }
    let _ = std::fs::remove_file(&tmp);
    Err("No image in clipboard".to_string())
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn read_clipboard_png_bytes() -> std::result::Result<Vec<u8>, String> {
    Err("Clipboard image paste is not supported on this OS".to_string())
}

/// Discovers custom Markdown slash commands from:
/// 1. `<cwd>/.ajelix/commands/*.md` (project team commands)
/// 2. `<cwd>/.claude/commands/*.md` (drop-in Claude Code compatibility)
/// 3. `<app_data>/commands/*.md` (personal global commands)
pub fn load_custom_commands(cwd: &Path, app_data: &Path) -> Vec<CustomSlashCommand> {
    let mut commands = Vec::new();
    let mut seen = HashSet::new();
    let dirs: [(&str, PathBuf); 3] = [
        ("project", cwd.join(".ajelix").join("commands")),
        ("claude", cwd.join(".claude").join("commands")),
        ("user", app_data.join("commands")),
    ];

    for (tag, dir) in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("md")))
            .collect();
        paths.sort();

        for path in paths {
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let slug: String = stem
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect::<String>()
                .to_ascii_lowercase();
            if slug.is_empty() {
                continue;
            }
            let trigger = format!("/{slug}");
            if !seen.insert(trigger.clone()) {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let (desc, body) = parse_command_markdown(&raw, tag);
            if body.trim().is_empty() {
                continue;
            }
            commands.push(CustomSlashCommand {
                trigger,
                description: desc,
                template: body,
            });
        }
    }
    commands
}

fn parse_command_markdown(raw: &str, tag: &str) -> (String, String) {
    let trimmed = raw.trim();
    let mut front_desc: Option<String> = None;
    let mut body = trimmed.to_string();

    if let Some(after_open) = trimmed.strip_prefix("---") {
        if let Some(end_idx) = after_open.find("\n---") {
            let fm = &after_open[..end_idx];
            for line in fm.lines() {
                if let Some(val) = line.trim().strip_prefix("description:") {
                    let clean = val.trim().trim_matches(|c| c == '"' || c == '\'').trim();
                    if !clean.is_empty() {
                        front_desc = Some(clean.to_string());
                    }
                }
            }
            let rest = &after_open[end_idx + 4..];
            body = rest.trim().to_string();
        }
    }

    let summary = front_desc.unwrap_or_else(|| {
        let first = body
            .lines()
            .map(|l| l.trim().trim_start_matches('#').trim())
            .find(|l| !l.is_empty())
            .unwrap_or("Custom command");
        let clipped: String = first.chars().take(52).collect();
        format!("[{tag}] {clipped}")
    });
    (summary, body)
}

impl CustomSlashCommand {
    pub fn expand(&self, args: &str) -> String {
        let trimmed_args = args.trim();
        if self.template.contains("$ARGUMENTS") {
            self.template.replace("$ARGUMENTS", trimmed_args)
        } else if trimmed_args.is_empty() {
            self.template.clone()
        } else {
            format!("{}\n\nArguments: {trimmed_args}", self.template)
        }
    }
}

/// Lists active git worktrees for the repository containing `cwd`.
pub fn list_git_worktrees(cwd: &Path) -> Vec<WorktreeEntry> {
    let Ok(out) = Command::new("git")
        .args(["worktree", "list", "--porcelain"])
        .current_dir(cwd)
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let canon_cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let text = String::from_utf8_lossy(&out.stdout);
    let mut entries = Vec::new();
    let mut cur_path: Option<PathBuf> = None;
    let mut cur_head = String::new();
    let mut cur_branch = String::new();

    let flush = |p: Option<PathBuf>, head: &str, branch: &str, list: &mut Vec<WorktreeEntry>| {
        if let Some(path) = p {
            let canon_p = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            let is_current = canon_cwd.starts_with(&canon_p) && canon_p.starts_with(&canon_cwd);
            let b = if branch.is_empty() {
                "(detached)".to_string()
            } else {
                branch
                    .strip_prefix("refs/heads/")
                    .unwrap_or(branch)
                    .to_string()
            };
            list.push(WorktreeEntry {
                path,
                branch: b,
                head_short: head.chars().take(7).collect(),
                is_current,
            });
        }
    };

    for line in text.lines() {
        if line.trim().is_empty() {
            flush(cur_path.take(), &cur_head, &cur_branch, &mut entries);
            cur_head.clear();
            cur_branch.clear();
        } else if let Some(p) = line.strip_prefix("worktree ") {
            cur_path = Some(PathBuf::from(p.trim()));
        } else if let Some(h) = line.strip_prefix("HEAD ") {
            cur_head = h.trim().to_string();
        } else if let Some(b) = line.strip_prefix("branch ") {
            cur_branch = b.trim().to_string();
        }
    }
    flush(cur_path.take(), &cur_head, &cur_branch, &mut entries);
    entries
}

/// Creates or reuses an isolated git worktree `<app_data>/worktrees/<repo>/<slug>`
/// on branch `ajelix/<slug>` so parallel Ajelix sessions never collide.
pub fn ensure_git_worktree(
    cwd: &Path,
    app_data: &Path,
    raw_name: &str,
) -> std::result::Result<(PathBuf, String), String> {
    let slug: String = raw_name
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect::<String>()
        .trim_matches('-')
        .to_ascii_lowercase();
    if slug.is_empty() {
        return Err("Worktree name cannot be empty (e.g. `feat-auth`)".to_string());
    }

    let top_out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(cwd)
        .output()
        .map_err(|e| format!("git failed: {e}"))?;
    if !top_out.status.success() {
        return Err("Current directory is not inside a git repository".to_string());
    }
    let repo_root = PathBuf::from(String::from_utf8_lossy(&top_out.stdout).trim());
    let repo_name = repo_root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("repo");

    let target_dir = app_data.join("worktrees").join(repo_name).join(&slug);
    let branch = format!("ajelix/{slug}");

    if target_dir.exists() {
        return Ok((target_dir, branch));
    }
    if let Some(parent) = target_dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    // Check if branch `ajelix/<slug>` already exists; if so check it out, else `-b` create it.
    let branch_exists = Command::new("git")
        .args(["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")])
        .current_dir(&repo_root)
        .status()
        .is_ok_and(|s| s.success());

    let out = if branch_exists {
        Command::new("git")
            .args([
                "worktree",
                "add",
                &target_dir.to_string_lossy(),
                &branch,
            ])
            .current_dir(&repo_root)
            .output()
    } else {
        Command::new("git")
            .args([
                "worktree",
                "add",
                "-b",
                &branch,
                &target_dir.to_string_lossy(),
            ])
            .current_dir(&repo_root)
            .output()
    }
    .map_err(|e| format!("git worktree add failed: {e}"))?;

    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok((target_dir, branch))
}

pub fn remove_git_worktree(cwd: &Path, target: &Path) -> std::result::Result<(), String> {
    let out = Command::new("git")
        .args(["worktree", "remove", "--force", &target.to_string_lossy()])
        .current_dir(cwd)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_workspace_at_file_attachments_and_deduplicates() {
        let tmp = std::env::temp_dir().join(format!("ajelix-feat-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::write(tmp.join("src").join("lib.rs"), "pub fn hi() {}\n").unwrap();
        std::fs::write(tmp.join("shot.png"), [0x89, b'P', b'N', b'G']).unwrap();

        let files = extract_prompt_attachments(
            "Check @src/lib.rs, @src/lib.rs and @shot.png plus @missing.rs!",
            &tmp,
        );
        let _ = std::fs::remove_dir_all(&tmp);

        assert_eq!(files.len(), 2);
        assert_eq!(files[0].path.as_deref(), Some("src/lib.rs"));
        assert_eq!(files[1].path.as_deref(), Some("shot.png"));
        assert_eq!(files[1].media_type.as_deref(), Some("image/png"));
    }

    #[test]
    fn loads_ajelix_and_claude_custom_slash_commands() {
        let ws = std::env::temp_dir().join(format!("ajelix-cmd-ws-{}", uuid::Uuid::new_v4()));
        let app = std::env::temp_dir().join(format!("ajelix-cmd-app-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(ws.join(".ajelix").join("commands")).unwrap();
        std::fs::create_dir_all(ws.join(".claude").join("commands")).unwrap();
        std::fs::write(
            ws.join(".ajelix").join("commands").join("deploy.md"),
            "---\ndescription: \"Deploy target environment\"\n---\nDeploy safely to $ARGUMENTS.",
        )
        .unwrap();
        std::fs::write(
            ws.join(".claude").join("commands").join("audit.md"),
            "# Security audit\nCheck OWASP top 10.",
        )
        .unwrap();

        let cmds = load_custom_commands(&ws, &app);
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&app);

        assert_eq!(cmds.len(), 2);
        let deploy = cmds.iter().find(|c| c.trigger == "/deploy").unwrap();
        assert_eq!(deploy.description, "Deploy target environment");
        assert_eq!(deploy.expand("staging"), "Deploy safely to staging.");

        let audit = cmds.iter().find(|c| c.trigger == "/audit").unwrap();
        assert!(audit.description.contains("[claude]"));
        assert_eq!(
            audit.expand("src/auth.rs"),
            "# Security audit\nCheck OWASP top 10.\n\nArguments: src/auth.rs"
        );
    }
}
