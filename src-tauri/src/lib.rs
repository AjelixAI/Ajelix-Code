pub mod auth;
pub mod agent_control;
pub mod chat_index;
pub mod checkpoints;
pub mod diagnostics;
pub mod hooks;
pub mod jobs;
pub mod lsp;
pub mod patch;
pub mod path_arena;
pub mod sandbox;
pub mod subagent;
// The modules below reach into Tauri (commands, the preview protocol, the
// updater). They are the desktop SHELL, not the engine, and the headless
// `ajelix-run` build must not link them: doing so drags in GTK and WebKit and
// makes the binary unbuildable in a slim Linux task image, which is what every
// benchmark container is.
pub mod capabilities;
#[cfg(feature = "desktop")]
pub mod commands;
pub mod engine_host;
pub mod error;
pub mod image_attachments;
pub mod mcp;
pub mod mcp_discovery;
pub mod models;
#[cfg(feature = "desktop")]
pub mod notifications;
#[cfg(feature = "desktop")]
pub mod preview;
pub mod process;
pub mod plugins;
pub mod products;
pub mod provider_config;
#[cfg(feature = "desktop")]
pub mod scheduler;
pub mod secrets;
#[cfg(feature = "desktop")]
pub mod single_instance;
#[cfg(feature = "desktop")]
pub mod state;
pub mod speech;
pub mod storage;
pub mod stream_batcher;
pub mod tools;
pub mod workspace;

#[cfg(feature = "desktop")]
use state::AppState;
#[cfg(feature = "desktop")]
use std::sync::Arc;
#[cfg(feature = "desktop")]
use tauri::{Emitter, Manager};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
#[cfg(feature = "desktop")]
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

#[cfg(feature = "desktop")]
pub fn run() {
    if !single_instance::acquire() {
        single_instance::activate_existing();
        return;
    }
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::Focused(true) = event {
                if let Some(webview) = window.app_handle().get_webview_window(window.label()) {
                    notifications::clear_badge(&webview);
                }
            }
        })
        .register_uri_scheme_protocol(preview::SCHEME, |context, request| {
            let state = context.app_handle().state::<Arc<AppState>>();
            preview::serve(&state.workspace, &request)
        })
        .setup(|app| {
            let _rt_guard = tauri::async_runtime::handle().inner().enter();
            let data_dir = match std::env::var("AJELIX_DATA_DIR") {
                Ok(dir) if !dir.trim().is_empty() => {
                    let path = std::path::PathBuf::from(dir.trim());
                    std::fs::create_dir_all(&path)?;
                    path
                }
                _ => app.path().app_data_dir()?,
            };
            // Diagnostics BEFORE state construction: an AppState failure is
            // exactly the kind of startup fault a support log must capture.
            let diagnostics = Arc::new(diagnostics::Diagnostics::new(data_dir.join("logs"))?);
            install_panic_hook(diagnostics.clone());
            app.manage(diagnostics.clone());
            let state = Arc::new(AppState::new(data_dir)?);
            // Needs an AppHandle (waking a turn emits run events), so it cannot
            // live in EngineHost::new.
            state.engine.start_job_supervisor(app.handle().clone());
            let playbook_scheduler = Arc::new(scheduler::PlaybookScheduler::new(
                Arc::new(state.products.clone()),
                Arc::new(state.engine.clone()),
                state.storage.clone(),
                state.workspace.clone(),
            ));
            playbook_scheduler.start(app.handle().clone());
            {
                let sched = playbook_scheduler.clone();
                let handle = app.handle().clone();
                state.engine.set_playbooks_changed_hook(move |id| {
                    sched.notify_changed();
                    let _ = handle.emit(
                        "product-changed",
                        serde_json::json!({ "kind": "playbooks", "id": id }),
                    );
                });
            }
            app.manage(playbook_scheduler);
            app.manage(state);
            diagnostics.log("info", &format!("AjelixCode {} started", env!("CARGO_PKG_VERSION")));
            Ok(())
        });
    let command_handler: Box<tauri::ipc::InvokeHandler<tauri::Wry>> =
        Box::new(tauri::generate_handler![
            commands::app_bootstrap,
            commands::report_error,
            commands::diagnostics_path,
            commands::diagnostics_tail,
            commands::app_version,
            commands::diagnostics_reveal,
            commands::open_external_url,
            commands::project_reveal_path,
            commands::project_open,
            commands::project_create,
            commands::project_open_folder,
            commands::project_update,
            commands::project_delete,
            commands::chat_list,
            commands::chats_list_all,
            commands::chat_create,
            commands::chat_get,
            commands::chat_get_export,
            commands::save_markdown_dialog,
            commands::chat_rename,
            commands::chat_star,
            commands::chat_delete,
            commands::chat_checkpoints,
            commands::chat_rewind,
            commands::chat_compact,
            commands::settings_get,
            commands::settings_save,
            commands::notification_test,
            commands::fs_list,
            commands::fs_read,
            commands::fs_read_bytes,
            commands::workspace_read_text,
            commands::fs_write,
            commands::fs_write_bytes,
            commands::fs_import_paths,
            commands::fs_upload_chunk,
            commands::fs_upload_finish,
            commands::fs_upload_abort,
            commands::fs_read_external_image,
            commands::fs_mkdir,
            commands::fs_move,
            commands::fs_copy,
            commands::fs_delete,
            commands::fs_search,
            commands::fs_find_files,
            commands::git_status,
            commands::git_status_summary,
            commands::git_switch_branch,
            commands::git_diff,
            commands::git_log,
            commands::git_restore,
            commands::plugins_list,
            commands::plugin_catalog,
            commands::plugin_install_from_catalog,
            commands::plugin_inspect,
            commands::plugin_install,
            commands::plugin_set_enabled,
            commands::plugin_uninstall,
            commands::skills_list,
            commands::skill_save,
            commands::skill_delete,
            commands::skill_import_github,
            commands::skill_import_zip,
            commands::agents_list,
            commands::live_agents,
            commands::agent_save,
            commands::agent_delete,
            commands::mcp_list,
            commands::mcp_save,
            commands::mcp_delete,
            commands::mcp_test,
            commands::mcp_discover,
            commands::mcp_import_discovered,
            commands::playbooks_list,
            commands::playbook_save,
            commands::playbook_delete,
            commands::playbook_schedule_save,
            commands::playbook_cron_preview,
            commands::playbook_run_now,
            commands::playbook_run_cancel,
            commands::playbook_running_list,
            commands::playbook_runs_list,
            commands::playbook_runs_clear,
            commands::playbook_runs_all,
            commands::playbook_runs_clear_all,
            commands::workspace_get,
            commands::workspace_save,
            commands::external_directories_list,
            commands::external_directory_grant,
            commands::external_directory_revoke,
            commands::external_directory_set_access,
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
            commands::auth_billing_summary,
            commands::speech_stop,
            commands::speech_append,
            commands::speech_start,
            commands::auth_sign_in,
            commands::auth_sign_out,
            commands::provider_config_get,
            commands::provider_config_save,
            commands::provider_config_test,
            commands::providers_list,
            commands::provider_upsert,
            commands::provider_delete,
            commands::provider_test,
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
    let app = builder
        .invoke_handler(move |invoke| {
            if invoke.message.webview().label().starts_with("preview-") {
                invoke
                    .resolver
                    .reject("IPC is disabled in workspace previews");
                return true;
            }
            command_handler(invoke)
        })
        .build(tauri::generate_context!())
        .expect("error while building AjelixCode");

    let flushing_exit = Arc::new(std::sync::atomic::AtomicBool::new(false));
    app.run(move |app_handle, event| {
        if let tauri::RunEvent::ExitRequested { api, .. } = event {
            if !flushing_exit.swap(true, std::sync::atomic::Ordering::SeqCst) {
                let sched = app_handle
                    .try_state::<Arc<scheduler::PlaybookScheduler>>()
                    .map(|s| s.inner().clone());
                let had_playbook_runs = sched.as_ref().is_some_and(|s| s.has_active_runs());
                if let Some(ref s) = sched {
                    s.cancel_all();
                }
                if let Some(state) = app_handle.try_state::<Arc<AppState>>() {
                    if state.engine.has_active_runs() || had_playbook_runs {
                        api.prevent_exit();
                        let state = state.inner().clone();
                        let handle = app_handle.clone();
                        let diagnostics = app_handle
                            .try_state::<Arc<diagnostics::Diagnostics>>()
                            .map(|d| d.inner().clone());
                        tauri::async_runtime::spawn(async move {
                            state
                                .engine
                                .shutdown_and_flush(std::time::Duration::from_secs(3))
                                .await;
                            if let Some(s) = sched {
                                let deadline = std::time::Instant::now()
                                    + std::time::Duration::from_millis(750);
                                while s.has_active_runs() && std::time::Instant::now() < deadline {
                                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                                }
                            }
                            if let Some(diag) = diagnostics {
                                diag.log("info", "Flushed active agent and playbook runs before exit");
                            }
                            handle.exit(0);
                        });
                    }
                }
            }
        }
    });
}
