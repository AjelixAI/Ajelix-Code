use crate::error::{error, Result};
use crate::models::{
    AgentDefinition, BootstrapState, ChatHistory, ChatSummary, KnowledgeBase, McpManifest,
    Playbook, Project, Settings, Skill, TodoItem,
};
use crate::state::AppState;
use crate::workspace::ShellApprovalMode;
use crate::storage::Storage;
use chrono::Utc;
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
        let history = state.storage.load_chat(&chat_id)?;
        let mut settings = state.storage.load_settings()?;
        settings.active_project_id = Some(history.summary.project_id.clone());
        settings.active_chat_id = Some(chat_id);
        state.storage.save_settings(&settings)?;
        Ok(history)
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
    manifest: McpManifest,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<McpManifest> {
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
    manifest: McpManifest,
    state: State<'_, HostedState>,
) -> CommandResult<crate::mcp::McpTestResult> {
    state.mcp.test(&manifest).await.map_err(|e| e.to_string())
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
) -> CommandResult<Playbook> {
    let state = state.inner().clone();
    let saved = blocking(move || state.products.save_playbook(playbook)).await?;
    product_changed(&app, "playbooks", Some(&saved.id));
    Ok(saved)
}

#[tauri::command]
pub async fn playbook_delete(
    id: String,
    app: AppHandle,
    state: State<'_, HostedState>,
) -> CommandResult<()> {
    let state = state.inner().clone();
    let event_id = id.clone();
    blocking(move || state.products.delete_playbook(&id)).await?;
    product_changed(&app, "playbooks", Some(&event_id));
    Ok(())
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
    state.auth.status().await.map_err(|e| e.to_string())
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
    let _ = app.emit("auth-changed", serde_json::json!({"signedIn": false}));
    Ok(())
}

#[tauri::command]
pub async fn models_list(
    state: State<'_, HostedState>,
) -> CommandResult<Vec<crate::auth::ModelSummary>> {
    state.auth.models_list().await.map_err(|e| e.to_string())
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

fn task_path(state: &AppState, chat_id: &str) -> Result<PathBuf> {
    let chat = state.storage.find_chat(chat_id)?;
    state
        .workspace
        .resolve(&chat.project_id, &format!(".ajelix/tasks/{chat_id}.json"))
}

fn product_changed(app: &AppHandle, kind: &str, id: Option<&str>) {
    let _ = app.emit(
        "product-changed",
        serde_json::json!({ "kind": kind, "id": id }),
    );
}
