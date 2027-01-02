use crate::error::{error, Result};
use crate::models::{
    AgentDefinition, BootstrapState, ChatHistory, ChatSummary, KnowledgeBase, McpManifest,
    Playbook, Project, Settings, Skill, TodoItem,
};
use crate::state::AppState;
use crate::workspace::ShellApprovalMode;
use crate::storage::Storage;
use chrono::Utc;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};
use uuid::Uuid;

type HostedState = Arc<AppState>;
type CommandResult<T> = std::result::Result<T, String>;

async fn blocking<T, F>(operation: F) -> CommandResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|e| format!("blocking operation failed: {e}"))?
        .map_err(|e| e.to_string())
}

/// Record a frontend failure in the support log.
///
/// Webview `console.error` is unreachable for both the user and support, so
/// every error funnel in main.js calls this instead. Best-effort by design: a
/// logging failure must never surface as a second error to the user.
#[tauri::command]
pub async fn report_error(
    level: Option<String>,
    message: String,
    detail: Option<String>,
    state: State<'_, std::sync::Arc<crate::diagnostics::Diagnostics>>,
) -> CommandResult<()> {
    let level = level
        .as_deref()
        .filter(|l| matches!(*l, "error" | "warn" | "info"))
        .unwrap_or("error");
    let line = match detail.as_deref().filter(|d| !d.trim().is_empty()) {
        Some(detail) => format!("{message} — {detail}"),
        None => message,
    };
    state.log(level, &line);
    Ok(())
}

/// Where the log lives, so the UI can show it and offer "copy" / "open folder".
/// The running build's version.
///
/// The About panel needs something to be "up to date" RELATIVE TO. Reading it
/// from the binary means it can never drift from what shipped, unlike a
/// hardcoded string in the UI.
#[tauri::command]
pub fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

#[tauri::command]
pub async fn diagnostics_path(
    state: State<'_, std::sync::Arc<crate::diagnostics::Diagnostics>>,
) -> CommandResult<String> {
    Ok(state.log_path().to_string_lossy().into_owned())
}

/// Reveal the log folder in the OS file manager.
///
/// Uses the platform opener directly rather than adding a plugin: one call,
/// no new dependency, and it cannot fail in a way that matters (a user who
/// cannot open the folder can still read the path we already returned).
#[tauri::command]
pub async fn diagnostics_reveal(
    state: State<'_, std::sync::Arc<crate::diagnostics::Diagnostics>>,
) -> CommandResult<()> {
    let directory = state.directory().to_path_buf();
    blocking(move || {
        #[cfg(target_os = "windows")]
        let mut command = {
            let mut c = std::process::Command::new("explorer");
            c.arg(&directory);
            c
        };
        #[cfg(target_os = "macos")]
        let mut command = {
            let mut c = std::process::Command::new("open");
            c.arg(&directory);
            c
        };
        #[cfg(all(unix, not(target_os = "macos")))]
        let mut command = {
            let mut c = std::process::Command::new("xdg-open");
            c.arg(&directory);
            c
        };
        command
            .spawn()
            .map_err(|e| crate::error::error(format!("cannot open {}: {e}", directory.display())))?;
        Ok(())
    })
    .await
}

/// Reveal a path inside a project in the OS file manager.
/// Strip Windows `\\?\` / `\\?\UNC\` verbatim prefixes that `fs::canonicalize`
/// produces. `explorer.exe` rejects verbatim paths (falling back to Documents
/// or failing to select the target), so we normalize before spawning it.
fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        path.to_path_buf()
    }
}

/// Validate that `relative` (if provided) stays inside `root` and return
/// `(display_path, is_file)`. Both sides are canonicalized before the prefix
/// check so Windows `\\?\` canonicalization matches consistently.
fn resolve_reveal_target(root: &Path, relative: Option<&str>) -> Result<(PathBuf, bool)> {
    let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let resolved = match relative.map(str::trim).filter(|p| !p.is_empty()) {
        Some(rel) => {
            let candidate = canonical_root.join(rel.trim_start_matches(['/', '\\']));
            let resolved = candidate.canonicalize().unwrap_or(candidate);
            if !resolved.starts_with(&canonical_root) {
                return Err(crate::error::error("path is outside the project"));
            }
            resolved
        }
        None => canonical_root,
    };
    if !resolved.exists() {
        return Err(crate::error::error("path no longer exists"));
    }
    let is_file = resolved.is_file();
    Ok((strip_verbatim_prefix(&resolved), is_file))
}

fn validate_external_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("url cannot be empty".to_owned());
    }
    if trimmed.chars().any(char::is_control) {
        return Err("url contains invalid control characters".to_owned());
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| "url is not a valid absolute URL".to_owned())?;
    if matches!(parsed.scheme(), "http" | "https" | "mailto") {
        Ok(parsed.as_str().to_owned())
    } else {
        Err("only http, https, and mailto links can be opened externally".to_owned())
    }
}

/// Open an external http(s)/mailto link in the user's default system browser.
#[tauri::command]
pub async fn open_external_url(url: String) -> CommandResult<()> {
    let target = validate_external_url(&url)?;
    blocking(move || {
        webbrowser::open(&target)
            .map(|_| ())
            .map_err(|err| crate::error::error(format!("could not open link in browser: {err}")))
    })
    .await
}

///
/// Scoped: the resolved path must stay INSIDE the project root. A reveal is a
/// harmless read-only action, but letting the UI name an arbitrary path would
/// turn it into a way to open `C:\Windows\System32` from a webview string, so
/// the guard is worth the three lines.
#[tauri::command]
pub async fn project_reveal_path(
    project_id: String,
    path: Option<String>,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let state = state.inner().clone();
    blocking(move || {
        let project = state.storage.get_project(&project_id)?;
        let root = state.workspace.project_root(&project_id)?;
        // Keep `project` in scope so its existence is checked even on the root
        // path; a deleted folder must fail rather than open the parent.
        let _ = project;
        let (target, is_file) = resolve_reveal_target(&root, path.as_deref())?;
        #[cfg(target_os = "windows")]
        let mut command = {
            use std::os::windows::process::CommandExt;
            let mut c = std::process::Command::new("explorer.exe");
            if is_file {
                // `/select,"<path>"` opens the containing folder and highlights
                // the exact file in Windows Explorer. `raw_arg` prevents Rust's
                // MSVCRT quoting from escaping the quotes Explorer expects.
                c.raw_arg(format!("/select,\"{}\"", target.display()));
            } else {
                c.arg(&target);
            }
            c
        };
        #[cfg(target_os = "macos")]
        let mut command = {
            let mut c = std::process::Command::new("open");
            if is_file {
                c.arg("-R");
            }
            c.arg(&target);
            c
        };
        #[cfg(all(unix, not(target_os = "macos")))]
        let mut command = {
            let mut c = std::process::Command::new("xdg-open");
            if is_file {
                c.arg(target.parent().unwrap_or(&target));
            } else {
                c.arg(&target);
            }
            c
        };
        command
            .spawn()
            .map_err(|e| crate::error::error(format!("cannot open {}: {e}", target.display())))?;
        Ok(())
    })
    .await
}

/// The tail of the log, for a "copy diagnostics" action. Bounded so a 2 MiB
/// log cannot be shipped through IPC in one blob.
#[tauri::command]
pub async fn diagnostics_tail(
    lines: Option<usize>,
    state: State<'_, std::sync::Arc<crate::diagnostics::Diagnostics>>,
) -> CommandResult<String> {
    let limit = lines.unwrap_or(200).clamp(1, 2000);
    let path = state.log_path();
    let Ok(bytes) = crate::storage::Storage::bounded_read(
        &path,
        crate::diagnostics::MAX_BYTES,
    ) else {
        return Ok(String::new());
    };
    let text = String::from_utf8_lossy(&bytes);
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(limit);
    Ok(all[start..].join("\n"))
}

#[tauri::command]
pub async fn app_bootstrap(state: State<'_, HostedState>) -> CommandResult<BootstrapState> {
    let state = state.inner().clone();
    blocking(move || {
        let settings = state.storage.load_settings()?;
        let projects = state.storage.list_projects()?;
        let active_project = settings
            .active_project_id
            .as_ref()
            .and_then(|id| projects.iter().find(|project| &project.id == id).cloned());
        let active_chat = settings
            .active_chat_id
            .as_ref()
            .and_then(|id| state.storage.find_chat(id).ok());
        Ok(BootstrapState {
            settings,
            projects,
            active_project,
            active_chat,
            workspace: state.products.workspace(),
            home_dir: std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(|value| std::path::PathBuf::from(value).to_string_lossy().into_owned())
                .unwrap_or_default(),
        })
    })
    .await
}

#[tauri::command]
pub async fn project_open(path: String, state: State<'_, HostedState>) -> CommandResult<Project> {
    open_project(state.inner().clone(), path, None, false).await
}

#[tauri::command]
pub async fn project_create(
    path: String,
    name: Option<String>,
    state: State<'_, HostedState>,
) -> CommandResult<Project> {
    open_project(state.inner().clone(), path, name, true).await
}

async fn open_project(
    state: HostedState,
    path: String,
    name: Option<String>,
    create: bool,
) -> CommandResult<Project> {
    blocking(move || {
        let path = PathBuf::from(path);
        if create {
            std::fs::create_dir_all(&path)?;
        }
        if !path.is_dir() {
            return Err(error("project path is not a directory"));
        }
        let canonical = std::fs::canonicalize(path)?;
        let canonical_string = canonical.to_string_lossy().into_owned();
        let existing =
            state.storage.list_projects()?.into_iter().find(|project| {
                std::fs::canonicalize(&project.path).ok().as_ref() == Some(&canonical)
            });
        let project = if let Some(existing) = existing {
            existing
        } else {
            let now = Utc::now().to_rfc3339();
            let name = name
                .filter(|value| !value.trim().is_empty())
                .or_else(|| {
                    canonical
                        .file_name()
                        .map(|value| value.to_string_lossy().into_owned())
                })
                .unwrap_or_else(|| "Workspace".to_owned());
            let project = Project {
                id: Uuid::new_v4().to_string(),
                name,
                path: canonical_string,
                created_at: now.clone(),
                updated_at: now,
                extra: Default::default(),
            };
            state.storage.save_project(&project)?;
            project
        };
        let mut settings = state.storage.load_settings()?;
        settings.active_project_id = Some(project.id.clone());
        settings.active_chat_id = None;
        state.storage.save_settings(&settings)?;
        Ok(project)
    })
    .await
}

#[tauri::command]
pub async fn project_update(
    mut project: Project,
    state: State<'_, HostedState>,
) -> CommandResult<Project> {
    let state = state.inner().clone();
    blocking(move || {
        let previous = state.storage.get_project(&project.id)?;
        if project.name.trim().is_empty() {
            return Err(error("project name cannot be empty"));
        }
        let path = std::fs::canonicalize(&project.path)
            .map_err(|e| error(format!("invalid project path: {e}")))?;
        if !path.is_dir() {
            return Err(error("project path is not a directory"));
        }
        project.path = path.to_string_lossy().into_owned();
        project.created_at = previous.created_at;
        project.updated_at = Utc::now().to_rfc3339();
        state.storage.save_project(&project)?;
        Ok(project)
    })
    .await
}

#[tauri::command]
pub async fn project_delete(id: String, state: State<'_, HostedState>) -> CommandResult<()> {
    let state = state.inner().clone();
    blocking(move || {
        state.storage.delete_project(&id)?;
        let mut settings = state.storage.load_settings()?;
        if settings.active_project_id.as_deref() == Some(id.as_str()) {
            settings.active_project_id = None;
            settings.active_chat_id = None;
            state.storage.save_settings(&settings)?;
        }
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn project_open_folder(
    path: String,
    state: State<'_, HostedState>,
) -> CommandResult<Project> {
    // Opening an EXISTING folder as a project. `create: false` keeps a typo or
    // a deleted folder from silently materializing an empty project.
    open_project(state.inner().clone(), path, None, false).await
}

#[tauri::command]
pub async fn chat_list(
    project_id: String,
    query: Option<String>,
    state: State<'_, HostedState>,
) -> CommandResult<Vec<ChatSummary>> {
    let state = state.inner().clone();
    blocking(move || state.storage.list_chats(&project_id, query.as_deref())).await
}

#[tauri::command]
pub async fn chats_list_all(
    query: Option<String>,
    state: State<'_, HostedState>,
) -> CommandResult<Vec<ChatSummary>> {
    let state = state.inner().clone();
    blocking(move || state.storage.list_all_chats(query.as_deref())).await
}

#[tauri::command]
pub async fn chat_create(
    project_id: String,
    agent_id: Option<String>,
    state: State<'_, HostedState>,
) -> CommandResult<ChatSummary> {
    let state = state.inner().clone();
    blocking(move || {
        let chat = state.storage.create_chat(&project_id, agent_id)?;
        let mut settings = state.storage.load_settings()?;
        settings.active_project_id = Some(project_id);
        settings.active_chat_id = Some(chat.id.clone());
        state.storage.save_settings(&settings)?;
        Ok(chat)
    })
    .await
}

#[tauri::command]
pub async fn chat_get(
    chat_id: String,
    state: State<'_, HostedState>,
) -> CommandResult<ChatHistory> {
    let state = state.inner().clone();
    blocking(move || {
        let mut history = state.storage.load_chat(&chat_id)?;
        let project_id = history.summary.project_id.clone();
        // Hydrate persisted `ajelix-attachment://` image references into data URIs
        // for the desktop webview (there is no local HTTP server at /api/storage/download).
        for msg in &mut history.messages {
            let Some(meta) = msg.metadata.as_mut() else {
                continue;
            };
            let Some(content_val) = meta.get("content") else {
                continue;
            };
            if !content_val.is_array() {
                continue;
            }
            if let Ok(content) = serde_json::from_value::<ajelix_agent::message::AgentContent>(
                content_val.clone(),
            ) {
                let hydrated =
                    crate::image_attachments::hydrate_images(&state.workspace, &project_id, content);
                if let Ok(hydrated_val) = serde_json::to_value(hydrated) {
                    meta["content"] = hydrated_val;
                }
            }
        }
        let mut settings = state.storage.load_settings()?;
        settings.active_project_id = Some(project_id);
        settings.active_chat_id = Some(chat_id);
        state.storage.save_settings(&settings)?;
        Ok(history)
    })
    .await
}

#[tauri::command]
pub async fn chat_get_export(
    chat_id: String,
    state: State<'_, HostedState>,
) -> CommandResult<ChatHistory> {
    let state = state.inner().clone();
    blocking(move || state.storage.load_chat(&chat_id)).await
}

/// Native Save-As dialog + UTF-8 file write for Markdown exports.
/// Keeping the dialog and the write in one command ensures JS can never name
/// an arbitrary filesystem path — only the destination the user picks.
#[tauri::command]
pub async fn save_markdown_dialog(
    default_name: String,
    content: String,
    app: tauri::AppHandle,
) -> CommandResult<Option<String>> {
    use tauri_plugin_dialog::DialogExt;
    blocking(move || {
        let safe_name = if default_name.trim().is_empty() {
            "chat.md".to_string()
        } else {
            default_name
        };
        let picked = app
            .dialog()
            .file()
            .set_file_name(&safe_name)
            .add_filter("Markdown", &["md"])
            .blocking_save_file();
        let Some(file_path) = picked else {
            return Ok(None);
        };
        let path = file_path
            .into_path()
            .map_err(|e| crate::error::error(format!("invalid save path: {e}")))?;
        std::fs::write(&path, content.as_bytes())
            .map_err(|e| crate::error::error(format!("could not write {}: {e}", path.display())))?;
        Ok(Some(path.display().to_string()))
    })
    .await
}

#[tauri::command]
pub async fn chat_rename(
    chat_id: String,
    topic: String,
    state: State<'_, HostedState>,
) -> CommandResult<ChatSummary> {
    let state = state.inner().clone();
    blocking(move || {
        if topic.trim().is_empty() {
            return Err(error("chat topic cannot be empty"));
        }
        let mut chat = state.storage.find_chat(&chat_id)?;
        chat.topic = topic;
        chat.updated_at = Utc::now().to_rfc3339();
        state.storage.save_chat_summary(&chat)?;
        Ok(chat)
    })
    .await
}

#[tauri::command]
pub async fn chat_star(
    chat_id: String,
    starred: bool,
    state: State<'_, HostedState>,
) -> CommandResult<ChatSummary> {
    let state = state.inner().clone();
    blocking(move || {
        let mut chat = state.storage.find_chat(&chat_id)?;
        chat.starred = starred;
        chat.updated_at = Utc::now().to_rfc3339();
        state.storage.save_chat_summary(&chat)?;
        Ok(chat)
    })
    .await
}

#[tauri::command]
pub async fn chat_delete(chat_id: String, state: State<'_, HostedState>) -> CommandResult<()> {
    let state = state.inner().clone();
    blocking(move || {
        state.storage.delete_chat(&chat_id)?;
        let mut settings = state.storage.load_settings()?;
        if settings.active_chat_id.as_deref() == Some(chat_id.as_str()) {
            settings.active_chat_id = None;
            state.storage.save_settings(&settings)?;
        }
        Ok(())
    })
    .await
}

/// List shadow git checkpoints captured before mutating turns in `chat_id`.
#[tauri::command]
pub async fn chat_checkpoints(
    chat_id: String,
    state: State<'_, HostedState>,
) -> CommandResult<Vec<crate::checkpoints::CheckpointInfo>> {
    let state = state.inner().clone();
    let project_id = blocking({
        let state = state.clone();
        let chat_id = chat_id.clone();
        move || Ok(state.storage.find_chat(&chat_id)?.project_id)
    })
    .await?;
    let root = blocking({
        let state = state.clone();
        move || state.workspace.project_root(&project_id)
    })
    .await?;
    crate::checkpoints::list_checkpoints(&root, &chat_id)
        .await
        .map_err(|e| e.to_string())
}

/// Rewind the project working tree back to the exact state before `turn_id`
/// without altering `HEAD` or the user's git history.
#[tauri::command]
pub async fn chat_rewind(
    chat_id: String,
    turn_id: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<crate::checkpoints::RewindResult> {
    let state = state.inner().clone();
    let project_id = blocking({
        let state = state.clone();
        let chat_id = chat_id.clone();
        move || Ok(state.storage.find_chat(&chat_id)?.project_id)
    })
    .await?;
    let root = blocking({
        let state = state.clone();
        move || state.workspace.project_root(&project_id)
    })
    .await?;
    let result = crate::checkpoints::restore_checkpoint(&root, &chat_id, &turn_id)
        .await
        .map_err(|e| e.to_string())?;
    state.workspace.invalidate_path_arena(&root);
    product_changed(&app, "workspace", Some(&chat_id));
    Ok(result)
}

#[tauri::command]
pub async fn chat_compact(
    chat_id: String,
    model: Option<String>,
    state: State<'_, HostedState>,
) -> CommandResult<crate::engine_host::CompactChatOutcome> {
    state
        .engine
        .compact_chat(&chat_id, model)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn settings_get(state: State<'_, HostedState>) -> CommandResult<Settings> {
    let state = state.inner().clone();
    blocking(move || state.storage.load_settings()).await
}

#[tauri::command]
pub async fn settings_save(
    settings: Settings,
    state: State<'_, HostedState>,
) -> CommandResult<Settings> {
    let state = state.inner().clone();
    blocking(move || {
        state.storage.save_settings(&settings)?;
        Ok(settings)
    })
    .await
}

#[tauri::command]
pub async fn notification_test(
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let settings = state.storage.load_settings().unwrap_or_default();
    crate::notifications::send_test(
        &app,
        settings.notify_on_complete_enabled(),
        settings.notify_taskbar_badge_enabled(),
    );
    Ok(())
}

#[tauri::command]
pub async fn fs_list(
    project_id: String,
    path: Option<String>,
    state: State<'_, HostedState>,
) -> CommandResult<Vec<crate::workspace::WorkspaceEntry>> {
    let workspace = state.workspace.clone();
    blocking(move || workspace.list(&project_id, path.as_deref())).await
}

#[tauri::command]
pub async fn fs_read(
    project_id: String,
    path: String,
    state: State<'_, HostedState>,
) -> CommandResult<String> {
    let workspace = state.workspace.clone();
    blocking(move || workspace.read(&project_id, &path)).await
}

/// Read a text file from the WORKSPACE store (skills, playbooks, knowledge).
///
/// Separate from `fs_read_bytes`, which is project-scoped. The preview passes
/// `scope=workspace` for a skill's SKILL.md; routing that through the project
/// reader made the file invisible.
#[tauri::command]
pub async fn workspace_read_text(
    path: String,
    state: State<'_, HostedState>,
) -> CommandResult<String> {
    let state = state.inner().clone();
    blocking(move || state.products.read_workspace_file(&path)).await
}

#[tauri::command]
pub async fn fs_read_bytes(
    project_id: String,
    path: String,
    state: State<'_, HostedState>,
) -> CommandResult<Vec<u8>> {
    let workspace = state.workspace.clone();
    blocking(move || workspace.read_bytes(&project_id, &path)).await
}

#[tauri::command]
pub async fn fs_write_bytes(
    project_id: String,
    path: String,
    content: Vec<u8>,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let workspace = state.workspace.clone();
    let event_path = path.clone();
    blocking(move || workspace.write_bytes(&project_id, &path, &content)).await?;
    product_changed(&app, "files", Some(&event_path));
    Ok(())
}

/// Native OS disk import: copies external files/folders directly into the
/// project folder without passing bytes through WebView2 IPC or JS memory.
#[tauri::command]
pub async fn fs_import_paths(
    project_id: String,
    target_dir: String,
    source_paths: Vec<String>,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<Vec<crate::workspace::ImportedEntry>> {
    let workspace = state.workspace.clone();
    let event_dir = target_dir.clone();
    let imported = blocking(move || {
        workspace.import_external_paths(&project_id, &target_dir, &source_paths)
    })
    .await?;
    product_changed(&app, "files", Some(&event_dir));
    Ok(imported)
}

/// Raw binary chunk receiver for HTML5 `File` uploads (clipboard paste / web
/// file inputs). Uses Tauri v2 `InvokeBody::Raw` — zero JSON number arrays.
#[tauri::command]
pub async fn fs_upload_chunk(
    request: tauri::ipc::Request<'_>,
    state: State<'_, HostedState>,
) -> CommandResult<u64> {
    let headers = request.headers();
    let project_id = headers
        .get("x-project-id")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| "missing x-project-id header".to_owned())?
        .to_owned();
    let upload_id = headers
        .get("x-upload-id")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| "missing x-upload-id header".to_owned())?
        .to_owned();
    let reset = headers
        .get("x-reset")
        .and_then(|v| v.to_str().ok())
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let bytes = match request.body() {
        tauri::ipc::InvokeBody::Raw(raw) => raw.clone(),
        tauri::ipc::InvokeBody::Json(_) => {
            return Err("fs_upload_chunk requires a raw binary body".to_owned());
        }
    };
    let workspace = state.workspace.clone();
    blocking(move || workspace.upload_write_chunk(&project_id, &upload_id, reset, &bytes)).await
}

#[tauri::command]
pub async fn fs_upload_finish(
    project_id: String,
    upload_id: String,
    path: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<u64> {
    let workspace = state.workspace.clone();
    let event_path = path.clone();
    let size = blocking(move || workspace.upload_finish(&project_id, &upload_id, &path)).await?;
    product_changed(&app, "files", Some(&event_path));
    Ok(size)
}

#[tauri::command]
pub async fn fs_upload_abort(
    project_id: String,
    upload_id: String,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let workspace = state.workspace.clone();
    blocking(move || workspace.upload_abort(&project_id, &upload_id)).await
}

#[tauri::command]
pub async fn fs_read_external_image(source_path: String) -> CommandResult<tauri::ipc::Response> {
    let bytes = blocking(move || crate::workspace::FileTree::read_external_image_bytes(&source_path))
        .await?;
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
pub async fn fs_write(
    project_id: String,
    path: String,
    content: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let workspace = state.workspace.clone();
    let event_path = path.clone();
    blocking(move || workspace.write(&project_id, &path, &content)).await?;
    product_changed(&app, "files", Some(&event_path));
    Ok(())
}

#[tauri::command]
pub async fn fs_mkdir(
    project_id: String,
    path: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let workspace = state.workspace.clone();
    let event_path = path.clone();
    blocking(move || workspace.mkdir(&project_id, &path)).await?;
    product_changed(&app, "files", Some(&event_path));
    Ok(())
}

#[tauri::command]
pub async fn fs_move(
    project_id: String,
    source: String,
    target: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let workspace = state.workspace.clone();
    let event_target = target.clone();
    blocking(move || workspace.move_path(&project_id, &source, &target)).await?;
    product_changed(&app, "files", Some(&event_target));
    Ok(())
}

#[tauri::command]
pub async fn fs_copy(
    project_id: String,
    source: String,
    target: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let workspace = state.workspace.clone();
    let event_target = target.clone();
    blocking(move || workspace.copy(&project_id, &source, &target)).await?;
    product_changed(&app, "files", Some(&event_target));
    Ok(())
}

#[tauri::command]
pub async fn fs_delete(
    project_id: String,
    path: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let workspace = state.workspace.clone();
    let event_path = path.clone();
    blocking(move || workspace.delete(&project_id, &path)).await?;
    product_changed(&app, "files", Some(&event_path));
    Ok(())
}

#[tauri::command]
pub async fn fs_search(
    project_id: String,
    query: String,
    limit: Option<usize>,
    state: State<'_, HostedState>,
) -> CommandResult<Vec<crate::workspace::SearchMatch>> {
    let workspace = state.workspace.clone();
    blocking(move || workspace.search(&project_id, &query, limit)).await
}

#[tauri::command]
pub async fn fs_find_files(
    project_id: String,
    query: String,
    limit: Option<usize>,
    state: State<'_, HostedState>,
) -> CommandResult<Vec<crate::workspace::WorkspaceEntry>> {
    let workspace = state.workspace.clone();
    blocking(move || workspace.find_files(&project_id, &query, limit)).await
}

#[tauri::command]
pub async fn git_status(
    project_id: String,
    state: State<'_, HostedState>,
) -> CommandResult<String> {
    state
        .workspace
        .git_status(&project_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn git_status_summary(
    project_id: String,
    state: State<'_, HostedState>,
) -> CommandResult<crate::workspace::GitStatus> {
    state
        .workspace
        .git_status_summary(&project_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn git_switch_branch(
    project_id: String,
    branch: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    state
        .workspace
        .git_switch_branch(&project_id, &branch)
        .await
        .map_err(|e| e.to_string())?;
    // The working tree changed wholesale — tell the file panel to reload.
    product_changed(&app, "files", None);
    Ok(())
}

#[tauri::command]
pub async fn git_diff(
    project_id: String,
    path: Option<String>,
    state: State<'_, HostedState>,
) -> CommandResult<String> {
    state
        .workspace
        .git_diff(&project_id, path.as_deref())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn git_log(
    project_id: String,
    path: Option<String>,
    state: State<'_, HostedState>,
) -> CommandResult<String> {
    state
        .workspace
        .git_log(&project_id, path.as_deref())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn git_restore(
    project_id: String,
    path: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    state
        .workspace
        .git_restore(&project_id, &path)
        .await
        .map_err(|e| e.to_string())?;
    product_changed(&app, "files", Some(&path));
    Ok(())
}

/// Installed plugins. A plugin is packaging for one or more Agent Skills;
/// the skills themselves appear through `skills_list` like any other.
#[tauri::command]
pub async fn plugins_list(
    state: State<'_, HostedState>,
) -> CommandResult<Vec<crate::plugins::InstalledPlugin>> {
    let state = state.inner().clone();
    blocking(move || state.products.plugins()).await
}

/// Inspect a folder BEFORE installing, so the UI can show what it contains and
/// refuse a bad directory without first copying it into the workspace.
#[tauri::command]
pub async fn plugin_inspect(
    path: String,
) -> CommandResult<crate::plugins::PluginManifest> {
    blocking(move || {
        let (manifest, _) = crate::products::ProductStore::read_manifest(std::path::Path::new(&path))?;
        Ok(manifest)
    })
    .await
}

/// The plugin catalog — what a user can browse and install.
///
/// A failed fetch is reported as an error, not an empty list: "the store has
/// nothing" and "we could not reach the store" need different words.
#[tauri::command]
pub async fn plugin_catalog() -> CommandResult<Vec<crate::plugins::CatalogPlugin>> {
    let catalog = crate::plugins::fetch_catalog(crate::plugins::PLUGIN_CATALOG_URL)
        .await
        .map_err(|e| e.to_string())?;
    Ok(catalog.plugins)
}

/// Install a catalog entry by name: download, extract, install.
///
/// The user never handles a folder. Provenance records the catalog entry, so
/// the Plugins panel can say where the bundle came from.
#[tauri::command]
pub async fn plugin_install_from_catalog(
    name: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<crate::plugins::InstalledPlugin> {
    let catalog = crate::plugins::fetch_catalog(crate::plugins::PLUGIN_CATALOG_URL)
        .await
        .map_err(|e| e.to_string())?;
    let entry = catalog
        .plugins
        .into_iter()
        .find(|plugin| plugin.name == name)
        .ok_or_else(|| format!("'{name}' is not in the plugin catalog"))?;

    let bytes = crate::plugins::download_archive(&entry.source)
        .await
        .map_err(|e| e.to_string())?;
    let files = crate::plugins::read_archive(&bytes).map_err(|e| e.to_string())?;
    let files = crate::plugins::strip_archive_root(files);
    let label = if entry.source.is_empty() {
        format!("catalog:{}", entry.name)
    } else {
        entry.source.clone()
    };

    let state = state.inner().clone();
    let subdirectory = entry.subdirectory.clone();
    let installed = blocking(move || {
        state
            .products
            .install_plugin_from_archive(files, subdirectory.as_deref(), &label)
    })
    .await?;
    product_changed(&app, "plugins", Some(&installed.id));
    product_changed(&app, "skills", None);
    Ok(installed)
}

#[tauri::command]
pub async fn plugin_install(
    path: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<crate::plugins::InstalledPlugin> {
    let state = state.inner().clone();
    let installed = blocking(move || {
        state
            .products
            .install_plugin(std::path::Path::new(&path))
    })
    .await?;
    product_changed(&app, "plugins", Some(&installed.id));
    // The skills arrived with the plugin, so the Skills panel must reload too.
    product_changed(&app, "skills", None);
    Ok(installed)
}

/// Switch a whole bundle on or off.
///
/// One switch, every skill the bundle contributed. The per-skill `enabled`
/// flag is untouched, so re-enabling restores exactly what was there.
#[tauri::command]
pub async fn plugin_set_enabled(
    id: String,
    enabled: bool,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<crate::plugins::InstalledPlugin> {
    let state = state.inner().clone();
    let event_id = id.clone();
    let updated = blocking(move || state.products.set_plugin_enabled(&id, enabled)).await?;
    product_changed(&app, "plugins", Some(&event_id));
    // The Skills panel lists what agents can use, so it must refresh too.
    product_changed(&app, "skills", None);
    Ok(updated)
}

#[tauri::command]
pub async fn plugin_uninstall(
    id: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let state = state.inner().clone();
    let event_id = id.clone();
    blocking(move || state.products.uninstall_plugin(&id)).await?;
    product_changed(&app, "plugins", Some(&event_id));
    product_changed(&app, "skills", None);
    Ok(())
}

#[tauri::command]
pub async fn skills_list(state: State<'_, HostedState>) -> CommandResult<Vec<Skill>> {
    let state = state.inner().clone();
    blocking(move || state.products.skills()).await
}

#[tauri::command]
pub async fn skill_save(
    skill: Skill,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<Skill> {
    let state = state.inner().clone();
    let saved = blocking(move || state.products.save_skill(skill)).await?;
    product_changed(&app, "skills", Some(&saved.id));
    Ok(saved)
}

/// Flatten a set of `(relative_path, utf8_text)` skill files into one `SKILL.md`
/// document. Prefers `SKILL.md` (shallowest first), then the largest markdown
/// file, then the largest text file; preserves YAML frontmatter cleanly and
/// appends supporting text files within the 4 MiB product storage budget.
fn assemble_skill_content(name: &str, mut texts: Vec<(String, String)>) -> Result<String> {
    if texts.is_empty() {
        return Err(error("no readable text or markdown files were found"));
    }
    texts.sort_by_key(|(path, text)| {
        let lower = path.to_lowercase();
        let file_name = lower.rsplit('/').next().unwrap_or(&lower);
        let depth = path.matches('/').count();
        let rank = if file_name == "skill.md" {
            0
        } else if lower.ends_with(".md") {
            1
        } else {
            2
        };
        (rank, depth, std::cmp::Reverse(text.len()))
    });
    let (_main_path, main_text) = texts.remove(0);
    let trimmed_start = main_text.trim_start();
    let mut content = if trimmed_start.starts_with("---") || trimmed_start.starts_with('#') {
        format!("{}\n", main_text.trim_end())
    } else {
        format!("# {name}\n\n{}\n", main_text.trim_end())
    };
    const MAX_ASSEMBLED_BYTES: usize = 3 * 1024 * 1024 + 512 * 1024;
    if !texts.is_empty() && content.len() < MAX_ASSEMBLED_BYTES {
        let mut added_header = false;
        for (path, text) in texts.iter().take(60) {
            let chunk = format!("\n### {path}\n\n```\n{text}\n```\n");
            let needed = chunk.len() + if added_header { 0 } else { 32 };
            if content.len().saturating_add(needed) > MAX_ASSEMBLED_BYTES {
                break;
            }
            if !added_header {
                content.push_str("\n---\n\n## Supporting files\n");
                added_header = true;
            }
            content.push_str(&chunk);
        }
    }
    Ok(content)
}

/// Split extracted archive files into the primary `SKILL.md` markdown body and
/// the remaining sibling files (`scripts/*`, `data/*`, `rules/*`) to be written
/// directly into the skill's folder on disk.
fn split_skill_main_and_bundled(
    name: &str,
    mut texts: Vec<(String, String)>,
) -> Result<(String, Vec<(String, Vec<u8>)>)> {
    if texts.is_empty() {
        return Err(error("no readable text or markdown files were found"));
    }
    texts.sort_by_key(|(path, text)| {
        let lower = path.to_lowercase();
        let file_name = lower.rsplit('/').next().unwrap_or(&lower);
        let depth = path.matches('/').count();
        let rank = if file_name == "skill.md" {
            0
        } else if lower.ends_with(".md") {
            1
        } else {
            2
        };
        (rank, depth, std::cmp::Reverse(text.len()))
    });
    let (main_path, main_text) = texts.remove(0);
    // Strip any shared folder prefix from main_path so bundled files are stored
    // relative to the skill root (e.g. `scripts/search.py`, `data/styles.csv`).
    let main_prefix = main_path
        .rsplit_once('/')
        .map(|(dir, _)| format!("{dir}/"))
        .unwrap_or_default();
    let trimmed_start = main_text.trim_start();
    let content = if trimmed_start.starts_with("---") || trimmed_start.starts_with('#') {
        format!("{}\n", main_text.trim_end())
    } else {
        format!("# {name}\n\n{}\n", main_text.trim_end())
    };
    let bundled: Vec<(String, Vec<u8>)> = texts
        .into_iter()
        .map(|(path, text)| {
            let rel = if !main_prefix.is_empty() {
                path.strip_prefix(&main_prefix).unwrap_or(&path).to_owned()
            } else {
                path
            };
            (rel, text.into_bytes())
        })
        .collect();
    Ok((content, bundled))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum GitHubSkillSource {
    DirectFile {
        raw_url: String,
    },
    RepoArchive {
        archive_url: String,
        fallback_archive_url: Option<String>,
        subdir: Option<String>,
    },
}

/// Parse a GitHub URL pointing at a skill folder (`.../tree/<ref>/<dir>`),
/// a specific skill file (`.../blob/<ref>/<file>` or `raw.githubusercontent.com/...`),
/// or a repository root (`https://github.com/owner/repo` or `owner/repo`).
fn parse_github_skill_url(input: &str) -> Result<GitHubSkillSource> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err(error("enter a GitHub URL first"));
    }
    // Strip query string / fragment before splitting path segments.
    let cleaned = raw
        .split(['?', '#'])
        .next()
        .unwrap_or(raw)
        .trim_end_matches('/');

    if cleaned.starts_with("https://raw.githubusercontent.com/")
        || cleaned.starts_with("http://raw.githubusercontent.com/")
    {
        return Ok(GitHubSkillSource::DirectFile {
            raw_url: cleaned.to_owned(),
        });
    }

    let rest = cleaned
        .strip_prefix("https://github.com/")
        .or_else(|| cleaned.strip_prefix("http://github.com/"))
        .or_else(|| cleaned.strip_prefix("https://www.github.com/"))
        .or_else(|| cleaned.strip_prefix("http://www.github.com/"));

    let path_str = match rest {
        Some(r) => r,
        None if !cleaned.contains("://") && cleaned.matches('/').count() == 1 => cleaned,
        None => {
            return Err(error(
                "enter a GitHub URL like https://github.com/owner/repo/tree/main/skills/my-skill",
            ))
        }
    };

    let parts: Vec<&str> = path_str.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() < 2 {
        return Err(error(
            "GitHub URL must include owner and repository (https://github.com/owner/repo)",
        ));
    }
    let owner = parts[0];
    let repo = parts[1].trim_end_matches(".git");
    if owner.is_empty() || repo.is_empty() {
        return Err(error("GitHub URL must include owner and repository"));
    }

    if parts.len() >= 5 && parts[2] == "blob" {
        let git_ref = parts[3];
        let file_path = parts[4..].join("/");
        return Ok(GitHubSkillSource::DirectFile {
            raw_url: format!(
                "https://raw.githubusercontent.com/{owner}/{repo}/{git_ref}/{file_path}"
            ),
        });
    }

    if parts.len() >= 4 && parts[2] == "tree" {
        let git_ref = parts[3];
        let subdir = if parts.len() > 4 {
            let joined = parts[4..].join("/");
            let decoded = percent_encoding::percent_decode_str(&joined)
                .decode_utf8_lossy()
                .trim_matches('/')
                .to_owned();
            if decoded.is_empty() { None } else { Some(decoded) }
        } else {
            None
        };
        return Ok(GitHubSkillSource::RepoArchive {
            archive_url: format!(
                "https://codeload.github.com/{owner}/{repo}/tar.gz/refs/heads/{git_ref}"
            ),
            fallback_archive_url: Some(format!(
                "https://codeload.github.com/{owner}/{repo}/tar.gz/{git_ref}"
            )),
            subdir,
        });
    }

    Ok(GitHubSkillSource::RepoArchive {
        archive_url: format!("https://codeload.github.com/{owner}/{repo}/tar.gz/refs/heads/main"),
        fallback_archive_url: Some(format!(
            "https://codeload.github.com/{owner}/{repo}/tar.gz/refs/heads/master"
        )),
        subdir: None,
    })
}

/// Extract readable UTF-8 text files from an already-unpacked archive, scoped to
/// an optional subdirectory inside the repository.
fn extract_skill_texts_from_archive(
    archive_bytes: &[u8],
    subdir: Option<&str>,
) -> Result<Vec<(String, String)>> {
    let files = crate::plugins::strip_archive_root(crate::plugins::read_archive(archive_bytes)?);
    let prefix = subdir
        .map(|s| s.trim_matches('/').replace('\\', "/"))
        .filter(|s| !s.is_empty());

    let mut texts: Vec<(String, String)> = Vec::new();
    for (raw_path, bytes) in files {
        let norm = raw_path.replace('\\', "/");
        let rel = match &prefix {
            Some(dir) => {
                let with_slash = format!("{dir}/");
                if let Some(rest) = norm.strip_prefix(&with_slash) {
                    rest.to_owned()
                } else if norm == *dir {
                    norm.rsplit('/').next().unwrap_or(&norm).to_owned()
                } else {
                    continue;
                }
            }
            None => norm,
        };
        if rel.is_empty()
            || rel.contains("__MACOSX/")
            || rel.split('/').any(|seg| seg.starts_with('.'))
        {
            continue;
        }
        if bytes.iter().take(8192).any(|byte| *byte == 0) {
            continue;
        }
        if let Ok(text) = String::from_utf8(bytes) {
            if !text.trim().is_empty() {
                texts.push((rel, text));
            }
        }
    }
    if texts.is_empty() {
        if let Some(dir) = prefix {
            return Err(error(format!(
                "no readable skill files found under '{dir}' in that repository"
            )));
        }
        return Err(error(
            "the repository contained no readable SKILL.md or text files",
        ));
    }
    Ok(texts)
}

/// Import a skill from a public GitHub folder, SKILL.md file, or repository URL.
#[tauri::command]
pub async fn skill_import_github(
    name: String,
    description: Option<String>,
    github_url: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<crate::models::Skill> {
    let trimmed_name = name.trim().to_owned();
    if trimmed_name.is_empty() {
        return Err("skill name is required".to_owned());
    }
    let source = parse_github_skill_url(&github_url).map_err(|e| e.to_string())?;
    let http = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(60))
        .user_agent(crate::auth::USER_AGENT)
        .build()
        .map_err(|e| format!("could not build HTTP client: {e}"))?;

    let (content, bundled_files) = match source {
        GitHubSkillSource::DirectFile { raw_url } => {
            let response = http
                .get(&raw_url)
                .send()
                .await
                .map_err(|e| format!("could not download skill from GitHub: {e}"))?;
            if !response.status().is_success() {
                return Err(format!(
                    "GitHub returned HTTP {} for that URL — check that the repository is public and the path exists",
                    response.status().as_u16()
                ));
            }
            let text = response
                .text()
                .await
                .map_err(|e| format!("could not read skill content from GitHub: {e}"))?;
            if text.trim().is_empty() {
                return Err("the linked GitHub file is empty".to_owned());
            }
            let body = assemble_skill_content(&trimmed_name, vec![("SKILL.md".to_owned(), text)])
                .map_err(|e| e.to_string())?;
            (body, Vec::new())
        }
        GitHubSkillSource::RepoArchive {
            archive_url,
            fallback_archive_url,
            subdir,
        } => {
            let mut response = http
                .get(&archive_url)
                .send()
                .await
                .map_err(|e| format!("could not download repository archive from GitHub: {e}"))?;
            if response.status() == reqwest::StatusCode::NOT_FOUND {
                if let Some(fallback) = fallback_archive_url {
                    response = http.get(&fallback).send().await.map_err(|e| {
                        format!("could not download repository archive from GitHub: {e}")
                    })?;
                }
            }
            if !response.status().is_success() {
                return Err(format!(
                    "GitHub returned HTTP {} — check that the repository is public and the branch/folder URL is correct",
                    response.status().as_u16()
                ));
            }
            let bytes = response
                .bytes()
                .await
                .map_err(|e| format!("could not read GitHub archive: {e}"))?;
            let name_for_build = trimmed_name.clone();
            blocking(move || {
                let texts = extract_skill_texts_from_archive(&bytes, subdir.as_deref())?;
                split_skill_main_and_bundled(&name_for_build, texts)
            })
            .await?
        }
    };

    let state = state.inner().clone();
    let url_meta = github_url.trim().to_owned();
    let result = blocking(move || {
        let mut extra = serde_json::Map::new();
        extra.insert("githubUrl".to_owned(), serde_json::Value::String(url_meta));
        let skill = crate::models::Skill {
            id: String::new(),
            name: trimmed_name,
            description: description.unwrap_or_default(),
            content,
            enabled: true,
            created_at: String::new(),
            updated_at: String::new(),
            extra,
        };
        let saved = state.products.save_skill(skill)?;
        if !bundled_files.is_empty() {
            state
                .products
                .write_skill_bundled_files(&saved.id, &bundled_files)?;
        }
        Ok(saved)
    })
    .await?;
    product_changed(&app, "skills", Some(&result.id));
    Ok(result)
}

/// Import a skill from a .zip of markdown/text files.
///
/// The panel used to POST a FormData body to `/api/skills/custom/zip`, which
/// the desktop build has NO handler for: `/api/*` is served by the local
/// dispatcher, not HTTP, so the upload could never succeed. Import happens here
/// instead, where the files can actually be read and written.
///
/// A skill is a name plus a markdown body, so the archive is flattened to text:
/// the largest `SKILL.md` (or the largest markdown file) becomes the skill's
/// content and the remaining text files are appended under a heading. Binary
/// entries are skipped rather than mangled into the body.
#[tauri::command]
pub async fn skill_import_zip(
    name: String,
    description: Option<String>,
    bytes: Vec<u8>,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<crate::models::Skill> {
    use std::io::Read;

    let state = state.inner().clone();
    let result = blocking(move || {
        const MAX_ENTRIES: usize = 400;
        const MAX_UNPACKED: usize = 4 * 1024 * 1024;

        let reader = std::io::Cursor::new(bytes);
        let mut archive =
            zip::ZipArchive::new(reader).map_err(|e| error(format!("not a readable .zip: {e}")))?;

        let mut texts: Vec<(String, String)> = Vec::new();
        let mut total = 0usize;
        for index in 0..archive.len().min(MAX_ENTRIES) {
            let mut entry = match archive.by_index(index) {
                Ok(entry) => entry,
                Err(_) => continue,
            };
            if !entry.is_file() {
                continue;
            }
            // zip 9 returns a Result from `name()` (it can fail on a
            // non-UTF-8 entry name); a broken name is not worth failing the
            // whole import for.
            let path = match entry.name() {
                Ok(name) => name.replace('\\', "/"),
                Err(_) => continue,
            };
            // Skip OS junk and anything that is obviously not a text skill file.
            if path.contains("__MACOSX/") || path.starts_with(".") {
                continue;
            }
            let remaining = MAX_UNPACKED.saturating_sub(total);
            let mut buffer = Vec::new();
            if std::io::Read::take(&mut entry, (remaining + 1) as u64)
                .read_to_end(&mut buffer)
                .is_err()
            {
                continue;
            }
            if buffer.len() > remaining {
                return Err(error("the archive is too large to import"));
            }
            total = total.saturating_add(buffer.len());
            // Binary sniff: a NUL in the first 8 KiB means "not text".
            if buffer.iter().take(8192).any(|byte| *byte == 0) {
                continue;
            }
            if let Ok(text) = String::from_utf8(buffer) {
                if !text.trim().is_empty() {
                    texts.push((path, text));
                }
            }
        }
        if texts.is_empty() {
            return Err(error("the archive contained no readable text files"));
        }

        let (content, bundled_files) = split_skill_main_and_bundled(&name, texts)?;

        let skill = crate::models::Skill {
            id: String::new(),   // prepare() assigns one
            name,
            description: description.unwrap_or_default(),
            content,
            enabled: true,
            created_at: String::new(),
            updated_at: String::new(),
            extra: Default::default(),
        };
        let saved = state.products.save_skill(skill)?;
        if !bundled_files.is_empty() {
            state
                .products
                .write_skill_bundled_files(&saved.id, &bundled_files)?;
        }
        Ok(saved)
    })
    .await?;
    product_changed(&app, "skills", Some(&result.id));
    Ok(result)
}

#[tauri::command]
pub async fn skill_delete(
    id: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let state = state.inner().clone();
    let event_id = id.clone();
    blocking(move || state.products.delete_skill(&id)).await?;
    product_changed(&app, "skills", Some(&event_id));
    Ok(())
}

/// Live subagents, for the sidebar's third level.
///
/// Polled rather than pushed: a subagent's progress changes on a human
/// timescale, and a poll costs one IPC call while an event stream would need its
/// own sink, its own reconnect logic, and a subscriber per window.
#[tauri::command]
pub async fn live_agents(state: State<'_, HostedState>) -> CommandResult<Vec<crate::agent_control::AgentView>> {
    Ok(state.inner().engine.list_live_agents())
}

#[tauri::command]
pub async fn agents_list(state: State<'_, HostedState>) -> CommandResult<Vec<AgentDefinition>> {
    let state = state.inner().clone();
    blocking(move || state.products.agents()).await
}

#[tauri::command]
pub async fn agent_save(
    agent: AgentDefinition,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<AgentDefinition> {
    let state = state.inner().clone();
    let saved = blocking(move || state.products.save_agent(agent)).await?;
    product_changed(&app, "agents", Some(&saved.id));
    Ok(saved)
}

#[tauri::command]
pub async fn agent_delete(
    id: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let state = state.inner().clone();
    let event_id = id.clone();
    blocking(move || state.products.delete_agent(&id)).await?;
    product_changed(&app, "agents", Some(&event_id));
    Ok(())
}

#[tauri::command]
pub async fn mcp_list(state: State<'_, HostedState>) -> CommandResult<Vec<McpManifest>> {
    let state = state.inner().clone();
    blocking(move || state.products.mcp()).await
}

#[tauri::command]
pub async fn mcp_save(
    mut manifest: McpManifest,
    env_values: Option<std::collections::BTreeMap<String, String>>,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<McpManifest> {
    if let Some(values) = env_values {
        use crate::secrets::SecretStore;
        let id_tag = if manifest.id.is_empty() {
            uuid::Uuid::new_v4().to_string()
        } else {
            manifest.id.clone()
        };
        for (k, v) in values {
            let secret_ref = format!("mcp-env-{id_tag}-{k}");
            crate::secrets::KeyringSecrets
                .set(&secret_ref, &v)
                .map_err(|e| e.to_string())?;
            manifest
                .env
                .insert(k, crate::models::SecretRef { secret_ref });
        }
    }
    let state = state.inner().clone();
    let saved = blocking(move || state.products.save_mcp(manifest)).await?;
    product_changed(&app, "mcp", Some(&saved.id));
    Ok(saved)
}

#[tauri::command]
pub async fn mcp_delete(
    id: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let state = state.inner().clone();
    let event_id = id.clone();
    blocking(move || state.products.delete_mcp(&id)).await?;
    product_changed(&app, "mcp", Some(&event_id));
    Ok(())
}

#[tauri::command]
pub async fn mcp_test(
    mut manifest: McpManifest,
    env_values: Option<std::collections::BTreeMap<String, String>>,
    state: State<'_, HostedState>,
) -> CommandResult<crate::mcp::McpTestResult> {
    if let Some(values) = env_values {
        use crate::secrets::SecretStore;
        let id_tag = if manifest.id.is_empty() {
            uuid::Uuid::new_v4().to_string()
        } else {
            manifest.id.clone()
        };
        for (k, v) in values {
            let secret_ref = format!("mcp-env-{id_tag}-{k}");
            crate::secrets::KeyringSecrets
                .set(&secret_ref, &v)
                .map_err(|e| e.to_string())?;
            manifest
                .env
                .insert(k, crate::models::SecretRef { secret_ref });
        }
    }
    state.mcp.test(&manifest).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn mcp_discover(
    state: State<'_, HostedState>,
) -> CommandResult<Vec<crate::mcp_discovery::DiscoveredMcpServer>> {
    let state = state.inner().clone();
    blocking(move || {
        let existing = state.products.mcp().unwrap_or_default();
        Ok(crate::mcp_discovery::discover_local_mcps(&existing))
    })
    .await
}

#[tauri::command]
pub async fn mcp_import_discovered(
    key: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<McpManifest> {
    let state = state.inner().clone();
    let saved = blocking(move || {
        crate::mcp_discovery::import_discovered_mcp(
            &state.products,
            &crate::secrets::KeyringSecrets,
            &key,
        )
    })
    .await?;
    product_changed(&app, "mcp", Some(&saved.id));
    Ok(saved)
}

#[tauri::command]
pub async fn playbooks_list(state: State<'_, HostedState>) -> CommandResult<Vec<Playbook>> {
    let state = state.inner().clone();
    blocking(move || state.products.playbooks()).await
}

#[tauri::command]
pub async fn playbook_save(
    playbook: Playbook,
    app: AppHandle,
    state: State<'_, HostedState>,
    scheduler: State<'_, Arc<crate::scheduler::PlaybookScheduler>>,
) -> CommandResult<Playbook> {
    let state = state.inner().clone();
    let saved = blocking(move || state.products.save_playbook(playbook)).await?;
    scheduler.notify_changed();
    product_changed(&app, "playbooks", Some(&saved.id));
    Ok(saved)
}

#[tauri::command]
pub async fn playbook_delete(
    id: String,
    app: AppHandle,
    state: State<'_, HostedState>,
    scheduler: State<'_, Arc<crate::scheduler::PlaybookScheduler>>,
) -> CommandResult<()> {
    let state = state.inner().clone();
    let event_id = id.clone();
    blocking(move || state.products.delete_playbook(&id)).await?;
    scheduler.notify_changed();
    product_changed(&app, "playbooks", Some(&event_id));
    Ok(())
}

#[tauri::command]
pub async fn playbook_schedule_save(
    id: String,
    schedule: Option<crate::models::PlaybookSchedule>,
    app: AppHandle,
    state: State<'_, HostedState>,
    scheduler: State<'_, Arc<crate::scheduler::PlaybookScheduler>>,
) -> CommandResult<Playbook> {
    if let Some(ref sched) = schedule {
        if sched.enabled || !sched.cron.trim().is_empty() {
            crate::scheduler::validate_cron_next(&sched.cron).map_err(|e| e.to_string())?;
        }
        if sched.mode == "script"
            && sched.enabled
            && sched
                .script_command
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
        {
            return Err("Script command is required when execution mode is Script.".to_owned());
        }
    }
    let state = state.inner().clone();
    let saved = blocking(move || {
        let mut pb = state.products.playbook(&id)?;
        let next_schedule = schedule.map(|mut s| {
            if let Some(prev) = pb.schedule.as_ref() {
                s.last_run_at = prev.last_run_at.clone();
                s.last_status = prev.last_status.clone();
            }
            s
        });
        pb.schedule = next_schedule;
        state.products.save_playbook(pb)
    })
    .await?;
    scheduler.notify_changed();
    product_changed(&app, "playbooks", Some(&saved.id));
    Ok(saved)
}

#[tauri::command]
pub async fn playbook_cron_preview(cron: String) -> CommandResult<String> {
    crate::scheduler::validate_cron_next(&cron).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn playbook_run_now(
    id: String,
    app: AppHandle,
    scheduler: State<'_, Arc<crate::scheduler::PlaybookScheduler>>,
) -> CommandResult<crate::models::PlaybookRunRecord> {
    scheduler
        .run_now(&app, &id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn playbook_run_cancel(
    id: String,
    scheduler: State<'_, Arc<crate::scheduler::PlaybookScheduler>>,
) -> CommandResult<bool> {
    Ok(scheduler.cancel_run(&id))
}

#[tauri::command]
pub async fn playbook_runs_list(
    id: String,
    limit: Option<usize>,
    state: State<'_, HostedState>,
) -> CommandResult<Vec<crate::models::PlaybookRunRecord>> {
    let state = state.inner().clone();
    blocking(move || state.products.playbook_runs(&id, limit.unwrap_or(20))).await
}

#[tauri::command]
pub async fn playbook_running_list(
    scheduler: State<'_, Arc<crate::scheduler::PlaybookScheduler>>,
) -> CommandResult<Vec<String>> {
    Ok(scheduler.running_ids())
}

#[tauri::command]
pub async fn playbook_runs_clear(
    id: String,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let state = state.inner().clone();
    blocking(move || state.products.clear_playbook_runs(&id)).await
}

#[tauri::command]
pub async fn playbook_runs_all(
    limit: Option<usize>,
    state: State<'_, HostedState>,
) -> CommandResult<Vec<crate::models::PlaybookRunRecord>> {
    let state = state.inner().clone();
    blocking(move || state.products.all_playbook_runs(limit.unwrap_or(50))).await
}

#[tauri::command]
pub async fn playbook_runs_clear_all(
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let state = state.inner().clone();
    blocking(move || state.products.clear_all_playbook_runs()).await
}

#[tauri::command]
pub async fn workspace_get(
    state: State<'_, HostedState>,
) -> CommandResult<crate::models::Workspace> {
    let state = state.inner().clone();
    blocking(move || Ok(state.products.workspace())).await
}

#[tauri::command]
pub async fn workspace_save(
    workspace: crate::models::Workspace,
    state: State<'_, HostedState>,
) -> CommandResult<crate::models::Workspace> {
    let state = state.inner().clone();
    blocking(move || state.products.save_workspace(workspace)).await
}

#[tauri::command]
/// Grants are PER PROJECT: the command takes the project it applies to, so a
/// grant made while working in one repository cannot be read by an agent
/// running in another.
pub async fn external_directories_list(
    project_id: String,
    state: State<'_, HostedState>,
) -> CommandResult<Vec<crate::workspace::ExternalGrant>> {
    let state = state.inner().clone();
    blocking(move || Ok(state.workspace.external_grant_entries(&project_id)?)).await
}

#[tauri::command]
pub async fn external_directory_grant(
    project_id: String,
    directory: String,
    access: Option<String>,
    state: State<'_, HostedState>,
) -> CommandResult<String> {
    let state = state.inner().clone();
    let level = crate::workspace::Access::parse(access.as_deref().unwrap_or("read"));
    blocking(move || {
        let canonical = state
            .workspace
            .grant_external_directory(&project_id, &directory, level)?;
        Ok(canonical.to_string_lossy().into_owned())
    })
    .await
}

/// Set a grant's level explicitly, in either direction.
///
/// Separate from `external_directory_grant`, which is upgrade-only so that
/// re-adding a folder cannot silently reduce existing access. A toggle needs
/// the opposite guarantee: when the user asks for read-only, they get
/// read-only.
#[tauri::command]
pub async fn external_directory_set_access(
    project_id: String,
    directory: String,
    access: String,
    state: State<'_, HostedState>,
) -> CommandResult<String> {
    let state = state.inner().clone();
    let level = crate::workspace::Access::parse(&access);
    blocking(move || {
        let canonical = state
            .workspace
            .set_external_directory_access(&project_id, &directory, level)?;
        Ok(canonical.to_string_lossy().into_owned())
    })
    .await
}

#[tauri::command]
pub async fn external_directory_revoke(
    project_id: String,
    directory: String,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let state = state.inner().clone();
    blocking(move || state.workspace.revoke_external_directory(&project_id, &directory)).await
}

#[tauri::command]
pub async fn shell_approvals_list(
    project_id: String,
    state: State<'_, HostedState>,
) -> CommandResult<Vec<String>> {
    let state = state.inner().clone();
    blocking(move || state.workspace.shell_approvals(&project_id)).await
}

/// Read the project's shell consent level ("auto" | "ask").
#[tauri::command]
pub async fn shell_approval_mode(
    project_id: String,
    state: State<'_, HostedState>,
) -> CommandResult<String> {
    let state = state.inner().clone();
    blocking(move || {
        Ok(state
            .workspace
            .shell_approval_mode(&project_id)
            .label()
            .to_owned())
    })
    .await
}

/// Set the project's shell consent level. Accepts "auto" or "ask".
#[tauri::command]
pub async fn shell_approval_mode_set(
    project_id: String,
    mode: String,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let state = state.inner().clone();
    blocking(move || {
        state
            .workspace
            .set_shell_approval_mode(&project_id, ShellApprovalMode::parse(&mode))
    })
    .await
}

#[tauri::command]
pub async fn shell_approval_revoke(
    project_id: String,
    pattern: String,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let state = state.inner().clone();
    blocking(move || state.workspace.revoke_shell_approval(&project_id, &pattern)).await
}

#[tauri::command]
pub async fn knowledge_list(state: State<'_, HostedState>) -> CommandResult<Vec<KnowledgeBase>> {
    let state = state.inner().clone();
    blocking(move || state.products.knowledge()).await
}

#[tauri::command]
pub async fn knowledge_save(
    knowledge: KnowledgeBase,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<KnowledgeBase> {
    let state = state.inner().clone();
    let saved = blocking(move || state.products.save_knowledge(knowledge)).await?;
    product_changed(&app, "knowledge", Some(&saved.id));
    Ok(saved)
}

#[tauri::command]
pub async fn knowledge_delete(
    id: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let state = state.inner().clone();
    let event_id = id.clone();
    blocking(move || state.products.delete_knowledge(&id)).await?;
    product_changed(&app, "knowledge", Some(&event_id));
    Ok(())
}

#[tauri::command]
pub async fn tasks_list(
    chat_id: String,
    state: State<'_, HostedState>,
) -> CommandResult<Vec<TodoItem>> {
    let state = state.inner().clone();
    blocking(move || {
        let path = task_path(&state, &chat_id)?;
        if !path.exists() {
            return Ok(Vec::new());
        }
        Storage::read_json(&path, 1024 * 1024)
    })
    .await
}

#[tauri::command]
pub async fn todos_set(
    chat_id: String,
    todos: Vec<TodoItem>,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let state = state.inner().clone();
    blocking(move || {
        let path = task_path(&state, &chat_id)?;
        Storage::write_json(&path, &todos)
    })
    .await
}

#[tauri::command]
pub async fn auth_status(state: State<'_, HostedState>) -> CommandResult<crate::auth::AuthStatus> {
    crate::provider_config::resolve_auth_status(&state.storage, &state.auth)
        .await
        .map_err(|e| e.to_string())
}

/// Start dictation: open the socket and stream events to the window.
///
/// The socket lives here because the platform wants a `Bearer` header on the
/// upgrade, which a browser cannot set. `speech-event` carries the transcript.
#[tauri::command]
pub async fn speech_start(
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let state = state.inner().clone();
    if !state.auth.status().await.is_ok_and(|s| s.signed_in) {
        return Err("Realtime dictation requires Ajelix Cloud sign-in.".to_owned());
    }
    let token = state
        .auth
        .access_token()
        .await
        .map_err(|e| format!("sign in to use dictation: {e}"))?;

    // One socket at a time: a second start retires the first instead of
    // leaving a tenant slot held by a window nobody is watching.
    {
        let mut slot = state.speech.lock().await;
        if let Some(existing) = slot.take() {
            existing.close();
        }
    }

    let app_for_events = app.clone();
    let emit: Arc<dyn Fn(crate::speech::SpeechEvent) + Send + Sync> =
        Arc::new(move |event| {
            use tauri::Emitter;
            let payload = match event {
                crate::speech::SpeechEvent::Delta(text) => {
                    serde_json::json!({"kind": "delta", "text": text})
                }
                crate::speech::SpeechEvent::Final(text) => {
                    serde_json::json!({"kind": "final", "text": text})
                }
                crate::speech::SpeechEvent::SpeechStarted => {
                    serde_json::json!({"kind": "speech_started"})
                }
                crate::speech::SpeechEvent::SpeechStopped => {
                    serde_json::json!({"kind": "speech_stopped"})
                }
                crate::speech::SpeechEvent::Closed(reason) => {
                    serde_json::json!({"kind": "closed", "reason": reason})
                }
            };
            let _ = app_for_events.emit("speech-event", payload);
        });

    // No model: the platform resolves the streaming STT model from the tenant
    // catalog, so a revoked or renamed id cannot strand the desktop.
    let session = crate::speech::open(
        crate::auth::SPEECH_REALTIME_URL,
        &token,
        None,
        emit,
    )
    .await
    .map_err(|e| e)?;

    *state.speech.lock().await = Some(session);
    Ok(())
}

/// One base64 PCM16 frame (100ms) from the renderer's mic worklet.
#[tauri::command]
pub async fn speech_append(
    audio: String,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let slot = state.speech.lock().await;
    match slot.as_ref() {
        Some(session) => {
            session.append(audio);
            Ok(())
        }
        // The socket closed under us; the UI already has the Closed event.
        None => Ok(()),
    }
}

/// Stop dictation and release the tenant slot.
#[tauri::command]
pub async fn speech_stop(state: State<'_, HostedState>) -> CommandResult<()> {
    let mut slot = state.speech.lock().await;
    if let Some(session) = slot.take() {
        session.close();
    }
    Ok(())
}

#[tauri::command]
pub async fn auth_billing_summary(
    state: State<'_, HostedState>,
) -> CommandResult<Option<crate::auth::BillingSummary>> {
    Ok(state.auth.billing_summary().await)
}

#[tauri::command]
pub async fn auth_sign_in(
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<crate::auth::Account> {
    let account = state.auth.sign_in().await.map_err(|e| e.to_string())?;
    let _ = app.emit(
        "auth-changed",
        serde_json::json!({"signedIn": true, "account": account}),
    );
    Ok(account)
}

#[tauri::command]
pub async fn auth_sign_out(app: AppHandle, state: State<'_, HostedState>) -> CommandResult<()> {
    state.auth.sign_out().await.map_err(|e| e.to_string())?;
    // Also deactivate custom/local provider mode so "Log out" cleanly returns
    // to the onboarding screen (preserving saved URL/model/keyring key).
    let storage = state.storage.clone();
    blocking(move || {
        let mut settings = storage.load_settings()?;
        let mut changed = false;
        if let Some(cfg) = settings.custom_provider.as_mut() {
            if cfg.enabled {
                cfg.enabled = false;
                changed = true;
            }
        }
        for provider in &mut settings.providers {
            if provider.enabled {
                provider.enabled = false;
                changed = true;
            }
        }
        if changed {
            storage.save_settings(&settings)?;
        }
        Ok(())
    })
    .await?;
    let _ = app.emit("auth-changed", serde_json::json!({"signedIn": false}));
    Ok(())
}

#[tauri::command]
pub async fn provider_config_get(
    state: State<'_, HostedState>,
) -> CommandResult<crate::provider_config::ProviderConfigView> {
    let storage = state.storage.clone();
    blocking(move || Ok(crate::provider_config::get_view(&storage, &crate::secrets::KeyringSecrets)))
        .await
}

#[tauri::command]
pub async fn provider_config_save(
    config: crate::provider_config::SaveProviderConfigRequest,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<crate::provider_config::ProviderConfigView> {
    let storage = state.storage.clone();
    let view = blocking(move || {
        crate::provider_config::save_config(&storage, &crate::secrets::KeyringSecrets, config)
    })
    .await?;
    let status = crate::provider_config::resolve_auth_status(&state.storage, &state.auth)
        .await
        .ok();
    let _ = app.emit(
        "auth-changed",
        serde_json::json!({
            "signedIn": status.as_ref().map(|s| s.signed_in).unwrap_or(view.enabled),
            "account": status.and_then(|s| s.account),
        }),
    );
    Ok(view)
}

#[tauri::command]
pub async fn provider_config_test(
    config: crate::provider_config::SaveProviderConfigRequest,
) -> CommandResult<crate::provider_config::ProviderTestResult> {
    Ok(crate::provider_config::test_connection(&crate::secrets::KeyringSecrets, config).await)
}

#[tauri::command]
pub async fn providers_list(
    state: State<'_, HostedState>,
) -> CommandResult<crate::provider_config::ProvidersOverview> {
    Ok(crate::provider_config::get_overview(
        &state.storage,
        &state.auth,
        &crate::secrets::KeyringSecrets,
    )
    .await)
}

#[tauri::command]
pub async fn provider_upsert(
    provider: crate::provider_config::UpsertProviderRequest,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<crate::provider_config::ProviderView> {
    let storage = state.storage.clone();
    let view = blocking(move || {
        crate::provider_config::upsert_provider(
            &storage,
            &crate::secrets::KeyringSecrets,
            provider,
        )
    })
    .await?;
    let status = crate::provider_config::resolve_auth_status(&state.storage, &state.auth)
        .await
        .ok();
    let _ = app.emit(
        "auth-changed",
        serde_json::json!({
            "signedIn": status.as_ref().map(|s| s.signed_in).unwrap_or(view.enabled),
            "account": status.and_then(|s| s.account),
        }),
    );
    Ok(view)
}

#[tauri::command]
pub async fn provider_delete(
    id: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let storage = state.storage.clone();
    blocking(move || {
        crate::provider_config::delete_provider(&storage, &crate::secrets::KeyringSecrets, &id)
    })
    .await?;
    let status = crate::provider_config::resolve_auth_status(&state.storage, &state.auth)
        .await
        .ok();
    let _ = app.emit(
        "auth-changed",
        serde_json::json!({
            "signedIn": status.as_ref().map(|s| s.signed_in).unwrap_or(false),
            "account": status.and_then(|s| s.account),
        }),
    );
    Ok(())
}

#[tauri::command]
pub async fn provider_test(
    provider: crate::provider_config::UpsertProviderRequest,
) -> CommandResult<crate::provider_config::ProviderTestResult> {
    Ok(crate::provider_config::test_provider(&crate::secrets::KeyringSecrets, provider).await)
}

#[tauri::command]
pub async fn models_list(
    state: State<'_, HostedState>,
) -> CommandResult<Vec<crate::auth::ModelSummary>> {
    crate::provider_config::resolve_models_list(&state.storage, &state.auth)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn send_message(
    request: crate::engine_host::SendMessageRequest,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<crate::engine_host::SendMessageAccepted> {
    state
        .engine
        .send_message(&app, request)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn cancel_run(chat_id: String, state: State<'_, HostedState>) -> CommandResult<()> {
    state
        .engine
        .cancel_run(&chat_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn steer_run(
    chat_id: String,
    content: String,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    state
        .engine
        .steer_run(&chat_id, &content)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn steer_sync(
    chat_id: String,
    pending: bool,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    state
        .engine
        .steer_sync(&chat_id, pending)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn run_events(
    chat_id: String,
    run_id: String,
    after: Option<String>,
    state: State<'_, HostedState>,
) -> CommandResult<Vec<crate::models::RunEvent>> {
    let state = state.inner().clone();
    blocking(move || {
        state
            .storage
            .run_events(&chat_id, &run_id, after.as_deref())
    })
    .await
}

#[tauri::command]
pub async fn submit_tool_result(
    request: crate::engine_host::ToolResultRequest,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    state
        .engine
        .submit_tool_result(request)
        .map_err(|e| e.to_string())
}

/// Where a chat's task list lives: the app's own data directory.
///
/// It used to live at `<workspace>/.ajelix/tasks/<chat>.json`, which wrote the
/// app's bookkeeping into the user's repository — untracked clutter in a clean
/// checkout, and a workspace mutation for anything that treats the tree as an
/// artifact (the benchmark grader caught exactly this).
fn task_path(state: &AppState, chat_id: &str) -> Result<PathBuf> {
    let directory = state.storage.root().join("tasks");
    std::fs::create_dir_all(&directory)?;
    Ok(directory.join(format!("{chat_id}.json")))
}

fn product_changed(app: &AppHandle, kind: &str, id: Option<&str>) {
    let _ = app.emit(
        "product-changed",
        serde_json::json!({ "kind": kind, "id": id }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_verbatim_prefix_handles_drive_unc_and_normal_paths() {
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\Users\dev\repo\main.rs")),
            PathBuf::from(r"C:\Users\dev\repo\main.rs")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\UNC\server\share\file.txt")),
            PathBuf::from(r"\\server\share\file.txt")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"C:\Users\dev\repo")),
            PathBuf::from(r"C:\Users\dev\repo")
        );
    }

    #[test]
    fn resolve_reveal_target_resolves_root_folders_files_and_blocks_escape() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        let sub = root.join("src");
        std::fs::create_dir_all(&sub).unwrap();
        let file = sub.join("app.js");
        std::fs::write(&file, "console.log(1);").unwrap();
        let outside = dir.path().join("secret.txt");
        std::fs::write(&outside, "nope").unwrap();

        let (root_target, root_is_file) = resolve_reveal_target(&root, None).unwrap();
        assert!(!root_is_file);
        assert!(!root_target.to_string_lossy().starts_with(r"\\?\"));
        assert!(root_target.exists());

        let (sub_target, sub_is_file) = resolve_reveal_target(&root, Some("src")).unwrap();
        assert!(!sub_is_file);
        assert_eq!(sub_target.file_name().and_then(|s| s.to_str()), Some("src"));

        let (file_target, is_file) = resolve_reveal_target(&root, Some("src/app.js")).unwrap();
        assert!(is_file);
        assert_eq!(
            file_target.file_name().and_then(|s| s.to_str()),
            Some("app.js")
        );
        assert!(!file_target.to_string_lossy().starts_with(r"\\?\"));

        let err = resolve_reveal_target(&root, Some("../secret.txt")).unwrap_err();
        assert!(err.to_string().contains("outside the project"));
    }

    #[test]
    fn parse_github_skill_url_handles_tree_blob_raw_and_repo_urls() {
        assert_eq!(
            parse_github_skill_url("https://github.com/acme/skills/tree/main/skills/invoice-parser/")
                .unwrap(),
            GitHubSkillSource::RepoArchive {
                archive_url: "https://codeload.github.com/acme/skills/tar.gz/refs/heads/main"
                    .to_owned(),
                fallback_archive_url: Some(
                    "https://codeload.github.com/acme/skills/tar.gz/main".to_owned()
                ),
                subdir: Some("skills/invoice-parser".to_owned()),
            }
        );

        assert_eq!(
            parse_github_skill_url("https://github.com/acme/skills/blob/dev/skills/pdf/SKILL.md")
                .unwrap(),
            GitHubSkillSource::DirectFile {
                raw_url: "https://raw.githubusercontent.com/acme/skills/dev/skills/pdf/SKILL.md"
                    .to_owned(),
            }
        );

        assert_eq!(
            parse_github_skill_url("https://raw.githubusercontent.com/acme/skills/main/SKILL.md")
                .unwrap(),
            GitHubSkillSource::DirectFile {
                raw_url: "https://raw.githubusercontent.com/acme/skills/main/SKILL.md".to_owned(),
            }
        );

        assert_eq!(
            parse_github_skill_url("https://github.com/acme/my-skill.git").unwrap(),
            GitHubSkillSource::RepoArchive {
                archive_url: "https://codeload.github.com/acme/my-skill/tar.gz/refs/heads/main"
                    .to_owned(),
                fallback_archive_url: Some(
                    "https://codeload.github.com/acme/my-skill/tar.gz/refs/heads/master".to_owned()
                ),
                subdir: None,
            }
        );

        assert!(parse_github_skill_url("https://example.com/not-github").is_err());
    }

    #[test]
    fn assemble_skill_content_prefers_skill_md_and_preserves_frontmatter() {
        let out = assemble_skill_content(
            "invoice-parser",
            vec![
                ("notes.md".to_owned(), "# Notes\nExtra context".to_owned()),
                (
                    "SKILL.md".to_owned(),
                    "---\nname: invoice-parser\n---\n\n## Steps\n1. Parse".to_owned(),
                ),
            ],
        )
        .unwrap();
        assert!(out.starts_with("---\nname: invoice-parser"));
        assert!(out.contains("## Supporting files"));
        assert!(out.contains("### notes.md"));
    }
}
