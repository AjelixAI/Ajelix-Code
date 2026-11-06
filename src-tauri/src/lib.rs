pub mod approvals;
pub mod auth;
pub mod commands;
pub mod engine_host;
pub mod error;
pub mod mcp;
pub mod models;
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
pub fn run() {
    if !single_instance::acquire() {
        single_instance::activate_existing();
        return;
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            app.manage(Arc::new(AppState::new(data_dir)?));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_bootstrap,
            commands::project_open,
            commands::project_create,
            commands::project_create_named,
            commands::project_update,
            commands::project_delete,
            commands::chat_list,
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
            commands::submit_tool_result,
            commands::approval_resolve,
        ])
        .run(tauri::generate_context!())
        .expect("error while running AjelixCode");
}
