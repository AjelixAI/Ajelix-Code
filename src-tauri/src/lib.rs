pub mod auth;
pub mod diagnostics;
pub mod capabilities;
pub mod commands;
pub mod engine_host;
pub mod error;
pub mod image_attachments;
pub mod mcp;
pub mod models;
pub mod preview;
pub mod process;
pub mod products;
pub mod secrets;
pub mod single_instance;
pub mod state;
pub mod storage;
pub mod tools;
pub mod workspace;

use state::AppState;
use std::sync::Arc;
use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
/// Route Rust panics into the support log.
///
/// The default hook prints to stderr, which a packaged app does not have — a
/// panic in the field was therefore completely silent. This records the payload
/// and location, then defers to the default hook so terminal runs still see it.
fn install_panic_hook(diagnostics: Arc<diagnostics::Diagnostics>) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "panic with a non-string payload".to_owned());
        let location = info
            .location()
            .map(|loc| format!("{}:{}", loc.file(), loc.line()));
        diagnostics.record_panic(&payload, location.as_deref());
        previous(info);
    }));
}

pub fn run() {
    if !single_instance::acquire() {
        single_instance::activate_existing();
        return;
    }
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .register_uri_scheme_protocol(preview::SCHEME, |context, request| {
            let state = context.app_handle().state::<Arc<AppState>>();
            preview::serve(&state.workspace, &request)
        })
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            // Diagnostics BEFORE state construction: an AppState failure is
            // exactly the kind of startup fault a support log must capture.
            let diagnostics = Arc::new(diagnostics::Diagnostics::new(data_dir.join("logs"))?);
            install_panic_hook(diagnostics.clone());
            app.manage(diagnostics.clone());
            app.manage(Arc::new(AppState::new(data_dir)?));
            diagnostics.log("info", &format!("AjelixCode {} started", env!("CARGO_PKG_VERSION")));
            Ok(())
        });
    let command_handler: Box<tauri::ipc::InvokeHandler<tauri::Wry>> =
        Box::new(tauri::generate_handler![
            commands::app_bootstrap,
            commands::report_error,
            commands::diagnostics_path,
            commands::diagnostics_tail,
            commands::diagnostics_reveal,
            commands::project_open,
            commands::project_create,
            commands::project_open_folder,
            commands::project_update,
            commands::project_delete,
            commands::chat_list,
            commands::chats_list_all,
            commands::chat_create,
            commands::chat_get,
            commands::chat_rename,
            commands::chat_star,
            commands::chat_delete,
            commands::settings_get,
            commands::settings_save,
            commands::fs_list,
            commands::fs_read,
            commands::fs_read_bytes,
            commands::fs_write,
            commands::fs_write_bytes,
            commands::fs_mkdir,
            commands::fs_move,
            commands::fs_copy,
            commands::fs_delete,
            commands::fs_search,
            commands::git_status,
            commands::git_status_summary,
            commands::git_switch_branch,
            commands::git_diff,
            commands::git_log,
            commands::git_restore,
            commands::skills_list,
            commands::skill_save,
            commands::skill_delete,
            commands::agents_list,
            commands::agent_save,
            commands::agent_delete,
            commands::mcp_list,
            commands::mcp_save,
            commands::mcp_delete,
            commands::mcp_test,
            commands::playbooks_list,
            commands::playbook_save,
            commands::playbook_delete,
            commands::workspace_get,
            commands::workspace_save,
            commands::external_directories_list,
            commands::external_directory_grant,
            commands::external_directory_revoke,
            commands::shell_approvals_list,
            commands::shell_approval_revoke,
            commands::shell_approval_mode,
            commands::shell_approval_mode_set,
            commands::knowledge_list,
            commands::knowledge_save,
            commands::knowledge_delete,
            commands::tasks_list,
            commands::todos_set,
            commands::auth_status,
            commands::auth_sign_in,
            commands::auth_sign_out,
            commands::models_list,
            commands::send_message,
            commands::cancel_run,
            commands::steer_run,
            commands::steer_sync,
            commands::run_events,
            commands::submit_tool_result,
            preview::open_workspace_preview,
            preview::set_workspace_preview_bounds,
            preview::hide_workspace_preview,
        ]);
    builder
        .invoke_handler(move |invoke| {
            if invoke.message.webview().label().starts_with("preview-") {
                invoke
                    .resolver
                    .reject("IPC is disabled in workspace previews");
                return true;
            }
            command_handler(invoke)
        })
        .run(tauri::generate_context!())
        .expect("error while running AjelixCode");
}
