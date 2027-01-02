//! Desktop engine host: authenticated provider, local tools and run dispatch.

mod events;
mod pdf;
mod prompt;
mod tools;
#[cfg(test)]
mod run_tests;

pub use events::EngineStreamEvent;
pub use tools::RecallTool;
use events::{fail_run, forward_updates, LiveUpdateForwarder, RunEventSink};
use prompt::{
    agent_tool_policy, apply_plan_mode_policy, build_skills_prompt_section,
    build_system_prompt, compact_one_line, sanitize_tool_name, GuardedTool,
};
use tools::{
    ApplyPatchTool, FsTool, McpTool, PlaybookTool, QuestionTool,
    SkillTool, SubagentTool, TodoTool, UnifiedJobTool,
};

use crate::auth::{Account, AuthManager};
use crate::error::{error, Result};
use crate::mcp::McpService;
use crate::models::{
    AgentDefinition, ChatHistory, ChatMessage, ChatSummary, McpManifest, RunDone, RunEvent,
    RunState, Settings, TodoItem,
};
use crate::products::ProductStore;
use crate::storage::Storage;
use crate::tools::LocalTools;
use crate::workspace::FileTree;
use ajelix_agent::agent::{Agent, AgentConfig, AgentRunner};
use ajelix_agent::agent_loop::AgentLoop;
use ajelix_agent::context::AgentRunContext;
use ajelix_agent::memory::{MessageStore, SummarizingContextCompactor};
use ajelix_agent::message::{AgentContent, AgentContentPart, AgentMessage};
use ajelix_agent::middleware::AgentMiddlewarePipeline;
use ajelix_agent::provider::{OpenAiCompatibleProvider, ProviderConfig};
use ajelix_agent::resilience::{
    DefaultResiliencePipeline, ProviderCircuitBreakerRegistry, ResilienceOptions,
};
use ajelix_agent::response::{AgentResponseUpdate, UpdateType};
use ajelix_agent::steering::SteeringStop;
use ajelix_agent::tools::{
    execute_proxy_tool, AgentTool, DynamicDescriptionTool, EmitSseEvent, ToolExecutionContext,
    ToolExecutor, ToolRegistry, ToolRequestRegistry, ToolResult,
};
use ajelix_agent::CancellationToken;
use async_trait::async_trait;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
#[cfg(feature = "desktop")]
use tauri::{AppHandle, Emitter};
use tokio::sync::Mutex;
use uuid::Uuid;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachedFile {
    #[serde(default, alias = "filename")]
    pub name: Option<String>,
    #[serde(default, alias = "storagePath")]
    pub path: Option<String>,
    #[serde(default)]
    pub data: Option<String>,
    #[serde(default)]
    pub media_type: Option<String>,
    #[serde(default)]
    pub content_type: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendMessageRequest {
    pub chat_id: String,
    pub content: String,
    pub agent_id: Option<String>,
    pub model: Option<String>,
    pub parent_message_id: Option<String>,
    pub client_request_id: Option<String>,
    pub reasoning_effort: Option<String>,
    pub version: Option<i32>,
    #[serde(default)]
    pub steer_after: bool,
    #[serde(default)]
    pub files: Vec<AttachedFile>,
    /// Execution mode: `"code"` (default, full tools) or `"plan"` (read-only
    /// exploration + structured plan approval before mutating files).
    #[serde(default)]
    pub mode: Option<String>,
    /// Set when the SYSTEM started this turn (a job completion woke it), not
    /// the user. The transcript renders it as a notice instead of a bubble
    /// with text nobody typed.
    #[serde(default)]
    pub notice: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendMessageAccepted {
    pub run_id: String,
    pub chat_id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResultRequest {
    pub request_id: String,
    pub result: Option<String>,
    pub error: Option<String>,
}


struct RunControl {
    cancellation: Mutex<CancellationToken>,
    /// The legacy stop-request flag. Kept because the UI's `steer_sync` toggles
    /// it to show/hide "steering…" state independently of delivery.
    steering: Arc<SteeringStop>,
    /// Where a steer's TEXT goes. The flag above carries no payload, so before
    /// this existed `steer_run` accepted the user's message and discarded it.
    steering_queue: Mutex<Option<ajelix_agent::injection::SteeringQueue>>,
    /// The live run's result channel. Present only while a run is executing,
    /// which is exactly how the supervisor tells "deliver into the run" from
    /// "start a new turn".
    async_results: Mutex<Option<ajelix_agent::injection::AsyncResults>>,
}

#[derive(Clone)]
struct RunHandle {
    run_id: String,
    client_request_id: Option<String>,
    control: Arc<RunControl>,
}

async fn sync_steering(
    runs: &Mutex<HashMap<String, RunHandle>>,
    chat_id: &str,
    pending: bool,
) -> Result<()> {
    let handle = runs.lock().await.get(chat_id).cloned();
    match (handle, pending) {
        (Some(handle), true) => {
            if handle.control.cancellation.lock().await.is_cancelled() {
                return Err(error("the task is stopping and cannot be steered"));
            }
            handle.control.steering.request();
        }
        (Some(handle), false) => handle.control.steering.clear(),
        (None, true) => return Err(error("no running task for this chat")),
        (None, false) => {}
    }
    Ok(())
}

#[derive(Clone)]
pub struct EngineHost {
    storage: Arc<Storage>,
    products: ProductStore,
    workspace: Arc<FileTree>,
    mcp: McpService,
    auth: Arc<AuthManager>,
    requests: ToolRequestRegistry,
    runs: Arc<Mutex<HashMap<String, RunHandle>>>,
    /// Live subagents, addressed by name so a parent can steer them later.
    agents: crate::agent_control::AgentRegistry,
    /// ONE job registry for the whole app.
    ///
    /// It used to be constructed inside `build_tools`, which runs per call — so
    /// the registry the `bash` tool auto-backgrounded into, the one `job_start`
    /// wrote to, and the one `wait_for_jobs` read were three DIFFERENT
    /// registries. A backgrounded build was invisible to the wait that followed
    /// it. Jobs outlive the turn that starts them, so the registry must outlive
    /// it too.
    jobs: Option<Arc<crate::jobs::JobRegistry>>,
    /// Shared lazy LSP diagnostics manager (auto-detects installed servers on
    /// PATH; zero overhead when no server is installed).
    lsp: crate::lsp::LspManager,
    /// Desktop `AppHandle`, captured once at startup (and on `send_message`) so
    /// delegated subagents can emit live `run-event` / `run-done` streams into
    /// their child chat views just like top-level chats.
    #[cfg(feature = "desktop")]
    app: Arc<std::sync::OnceLock<AppHandle>>,
    /// Per-chat live stream channels registered by headless/TUI sessions so
    /// background subagents (`run_in_background: true`) and background shell
    /// jobs (`job_start`) can wake the chat and stream their results in CLI TUI.
    channels: Arc<Mutex<HashMap<String, tokio::sync::mpsc::UnboundedSender<EngineStreamEvent>>>>,
    /// Ensures the headless background job reaper is started at most once.
    job_supervisor_started: Arc<std::sync::atomic::AtomicBool>,
    /// Hook invoked when the agent creates/updates/deletes a playbook via `PlaybookTool`
    /// so the UI refreshes immediately and the cron scheduler re-reads schedules.
    on_playbooks_changed: Arc<std::sync::OnceLock<Arc<dyn Fn(Option<&str>) + Send + Sync>>>,
}

/// Spawn a background async task safely whether or not the calling thread has
/// entered a Tokio runtime (for example, Tauri's synchronous `Builder::setup`
/// hook runs on the main UI thread before entering Tokio).
fn spawn_background_task<F>(fut: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(fut);
    } else {
        #[cfg(feature = "desktop")]
        {
            tauri::async_runtime::spawn(fut);
        }
        #[cfg(not(feature = "desktop"))]
        {
            panic!("spawn_background_task requires an active Tokio runtime in headless mode");
        }
    }
}

impl EngineHost {
    pub fn new(
        storage: Arc<Storage>,
        products: ProductStore,
        workspace: Arc<FileTree>,
        mcp: McpService,
        auth: Arc<AuthManager>,
    ) -> Self {
        // Captured before `storage` is moved into the struct.
        let storage_root = storage.root().to_path_buf();
        let jobs = crate::jobs::JobRegistry::new(storage_root.join("jobs"))
            .ok()
            .map(Arc::new);
        let engine = Self {
            storage,
            products,
            workspace,
            mcp,
            auth,
            requests: ToolRequestRegistry::new(),
            runs: Arc::new(Mutex::new(HashMap::new())),
            agents: crate::agent_control::AgentRegistry::new(),
            jobs: jobs.clone(),
            lsp: crate::lsp::LspManager::new(),
            #[cfg(feature = "desktop")]
            app: Arc::new(std::sync::OnceLock::new()),
            channels: Arc::new(Mutex::new(HashMap::new())),
            job_supervisor_started: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            on_playbooks_changed: Arc::new(std::sync::OnceLock::new()),
        };
        engine
    }

    /// Register a callback invoked whenever `PlaybookTool` creates, updates,
    /// or deletes a playbook (wakes the cron scheduler & notifies the UI).
    pub fn set_playbooks_changed_hook<F>(&self, hook: F)
    where
        F: Fn(Option<&str>) + Send + Sync + 'static,
    {
        let _ = self.on_playbooks_changed.set(Arc::new(hook));
    }

    /// Start the supervisor that consumes job completions.
    ///
    /// Called once at startup with an `AppHandle`, because waking a turn needs
    /// one and the host is built before Tauri is ready. The supervisor owns a
    /// host clone and decides per completion:
    ///
    ///   * a run is live  -> push into its result channel (delivered between
    ///                       tool calls, which is the cheaper path)
    ///   * otherwise      -> START A NEW TURN, so a job that finishes after the
    ///                       model ended its turn is still reported
    ///
    /// The second case is the one this whole change exists for: without it,
    /// delivery only worked while the model happened to still be working.
    #[cfg(feature = "desktop")]
    pub fn start_job_supervisor(&self, app: AppHandle) {
        let _ = self.app.set(app);
        self.start_headless_job_supervisor();
    }

    /// Start the background job reaper & completion supervisor (works in both
    /// Tauri Desktop and native CLI/TUI sessions, even when called from a
    /// synchronous setup thread without an entered Tokio runtime).
    pub fn start_headless_job_supervisor(&self) {
        if self
            .job_supervisor_started
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return;
        }
        let Some(jobs) = self.jobs.clone() else { return };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(String, String)>();
        jobs.on_completion(tx);
        let reaper = jobs.clone();
        spawn_background_task(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_millis(500));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                reaper.tick();
            }
        });
        let host = self.clone();
        spawn_background_task(async move {
            while let Some((chat_id, summary)) = rx.recv().await {
                host.deliver_async_completion(
                    &chat_id,
                    &summary,
                    "This arrived while you were not running. Read the job output and tell the user what it produced.",
                )
                .await;
            }
        });
    }

    /// Deliver an asynchronous completion (background job or background subagent)
    /// to `chat_id`: push directly into the live run's inbox if one is active,
    /// otherwise wake a fresh turn in Desktop or CLI TUI with bounded retries
    /// so concurrent completions never get dropped.
    pub(super) async fn deliver_async_completion(
        &self,
        chat_id: &str,
        summary: &str,
        wake_footer: &str,
    ) {
        if self.push_to_live_run(chat_id, summary).await {
            return;
        }
        #[cfg(feature = "desktop")]
        if let Some(app) = self.app.get().cloned() {
            let mut attempt = 0;
            loop {
                match self
                    .wake_turn_with_footer(&app, chat_id, summary, wake_footer)
                    .await
                {
                    Ok(()) => return,
                    Err(_) if attempt < 10 => {
                        attempt += 1;
                        tokio::time::sleep(std::time::Duration::from_millis(750)).await;
                        if self.push_to_live_run(chat_id, summary).await {
                            return;
                        }
                    }
                    Err(_) => return,
                }
            }
        }

        let maybe_tx = self
            .channels
            .lock()
            .await
            .get(chat_id)
            .cloned()
            .filter(|tx| !tx.is_closed());
        if let Some(tx) = maybe_tx {
            let mut attempt = 0;
            loop {
                match self
                    .wake_turn_with_channel(tx.clone(), chat_id, summary, wake_footer)
                    .await
                {
                    Ok(()) => break,
                    Err(_) if attempt < 10 => {
                        attempt += 1;
                        tokio::time::sleep(std::time::Duration::from_millis(750)).await;
                        if self.push_to_live_run(chat_id, summary).await {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        }
    }

    /// Push a completion into the live run, if there is one.
    ///
    /// Returns false when no run is reading, and the caller must wake a turn.
    /// The push happens while the `runs` lock is held, which is the same lock
    /// `finish_run` takes to clear the channel and drop the handle. That makes
    /// "is a run live?" and "put it in its inbox" one step: a completion can
    /// no longer land in a channel whose reader has just gone away, where the
    /// notice would sit in an orphaned buffer and never be seen.
    async fn push_to_live_run(&self, chat_id: &str, summary: &str) -> bool {
        let runs = self.runs.lock().await;
        let Some(handle) = runs.get(chat_id) else {
            return false;
        };
        let slot = handle.control.async_results.lock().await;
        match slot.as_ref() {
            Some(channel) => {
                channel.push(summary);
                true
            }
            None => false,
        }
    }

    /// Start a fresh turn whose purpose is to report a completed background job or subagent.
    #[cfg(feature = "desktop")]
    async fn wake_turn_with_footer(
        &self,
        app: &AppHandle,
        chat_id: &str,
        summary: &str,
        footer: &str,
    ) -> Result<()> {
        self.send_message(
            app,
            SendMessageRequest {
                chat_id: chat_id.to_owned(),
                content: format!("{summary}\n\n{footer}"),
                agent_id: None,
                model: None,
                parent_message_id: None,
                client_request_id: None,
                reasoning_effort: None,
                version: None,
                steer_after: false,
                notice: true,
                files: Vec::new(),
                mode: None,
            },
        )
        .await
        .map(|_| ())
    }

    async fn wake_turn_with_channel(
        &self,
        tx: tokio::sync::mpsc::UnboundedSender<EngineStreamEvent>,
        chat_id: &str,
        summary: &str,
        footer: &str,
    ) -> Result<()> {
        self.send_message_with_channel(
            SendMessageRequest {
                chat_id: chat_id.to_owned(),
                content: format!("{summary}\n\n{footer}"),
                agent_id: None,
                model: None,
                parent_message_id: None,
                client_request_id: None,
                reasoning_effort: None,
                version: None,
                steer_after: false,
                notice: true,
                files: Vec::new(),
                mode: None,
            },
            tx,
        )
        .await
        .map(|_| ())
    }

    #[cfg(feature = "desktop")]
    pub async fn send_message(
        &self,
        app: &AppHandle,
        request: SendMessageRequest,
    ) -> Result<SendMessageAccepted> {
        let _ = self.app.set(app.clone());
        self.send_message_inner(request, Some(app.clone()), None).await
    }

    /// Headless / CLI / TUI entry point: dispatches a chat turn using the exact
    /// same engine, tools, permissions, compaction, and persistence as Desktop,
    /// streaming `EngineStreamEvent`s into `tx`.
    pub async fn send_message_with_channel(
        &self,
        request: SendMessageRequest,
        tx: tokio::sync::mpsc::UnboundedSender<EngineStreamEvent>,
    ) -> Result<SendMessageAccepted> {
        self.channels
            .lock()
            .await
            .insert(request.chat_id.clone(), tx.clone());
        self.send_message_inner(request, None, Some(tx)).await
    }

    async fn send_message_inner(
        &self,
        request: SendMessageRequest,
        #[cfg(feature = "desktop")] app: Option<AppHandle>,
        #[cfg(not(feature = "desktop"))] _app: Option<()>,
        channel: Option<tokio::sync::mpsc::UnboundedSender<EngineStreamEvent>>,
    ) -> Result<SendMessageAccepted> {
        ensure_message_admission(&request.content, !request.files.is_empty())?;
        let client_request_id = request
            .client_request_id
            .as_deref()
            .map(|id| {
                Uuid::parse_str(id)
                    .map(|id| id.to_string())
                    .map_err(|_| error("clientRequestId must be a UUID"))
            })
            .transpose()?;
        if let Some(key) = client_request_id.as_deref() {
            if let Some(run_id) = self.storage.accepted_run(&request.chat_id, key)? {
                return Ok(SendMessageAccepted {
                    run_id,
                    chat_id: request.chat_id,
                });
            }
        }
        if let Some(handle) = self.runs.lock().await.get(&request.chat_id).cloned() {
            if client_request_id.is_some() && handle.client_request_id == client_request_id {
                return Ok(SendMessageAccepted {
                    run_id: handle.run_id,
                    chat_id: request.chat_id,
                });
            }
            let cancelling = handle.control.cancellation.lock().await.is_cancelled();
            if !cancelling {
                return Err(error("this chat already has a running task"));
            }
            self.wait_for_run_removal(&request.chat_id, &handle.run_id)
                .await?;
        }
        let chat = self.storage.find_chat(&request.chat_id)?;
        let settings = self.storage.load_settings()?;
        let agent_definition = self.resolve_agent(request.agent_id, &chat, &settings)?;
        let requested_model = request
            .model
            .clone()
            .filter(|m| !m.trim().is_empty())
            .or_else(|| agent_definition.model.clone());
        let model = self.resolve_model(requested_model, &settings).await?;
        let (provider_settings, is_byok) =
            crate::provider_config::resolve_provider_settings(&self.storage, &self.auth, &model)
                .await?;
        let account = crate::provider_config::resolve_auth_status(&self.storage, &self.auth)
            .await?
            .account
            .unwrap_or(Account {
                subject: "local-user".into(),
                email: None,
                name: None,
                org: None,
                tenant_id: None,
            });
        let history = self.storage.load_chat(&chat.id)?;
        let parent = valid_parent_message(&history, request.parent_message_id.as_deref());
        let mut user = build_user_message(
            request.content.trim(),
            client_request_id.as_deref(),
            parent,
            request.version,
        )?;
        if request.notice {
            // The model sees a normal user turn; only the UI distinguishes it.
            user.name = Some("JobNotice".into());
        }
        if !request.files.is_empty() {
            let mut parts = initial_content_parts(request.content.trim());
            let mut image_count = 0_usize;
            let mut aggregate_bytes = 0_usize;
            for file in &request.files {
                // Fast path for workspace files: never read huge/binary files (videos, PDFs, archives)
                // into RAM or inline raw bytes into chat history.
                if file.data.as_deref().map(str::trim).unwrap_or("").is_empty() {
                    if let Some(rel_path) = file.path.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
                        let inferred = crate::image_attachments::normalize_media_type(
                            file.media_type
                                .as_deref()
                                .or(file.content_type.as_deref())
                                .or_else(|| infer_media_type_from_name(rel_path))
                                .unwrap_or("application/octet-stream"),
                        );
                        if !inferred.starts_with("image/") {
                            if let Ok(resolved) = self.workspace.resolve(&chat.project_id, rel_path) {
                                if let Ok(meta) = std::fs::metadata(&resolved) {
                                    let len = meta.len();
                                    let is_binary_mime = inferred.starts_with("video/")
                                        || inferred.starts_with("audio/")
                                        || matches!(
                                            inferred.as_str(),
                                            "application/pdf"
                                                | "application/zip"
                                                | "application/gzip"
                                                | "application/x-tar"
                                                | "application/octet-stream"
                                        );
                                    if is_binary_mime || len > 256 * 1024 {
                                        parts.push(AgentContentPart::text(format!(
                                            "Attached file in workspace: `{rel_path}` ({len} bytes, {inferred}). Use workspace tools (`read_file`, `bash`, etc.) to inspect it."
                                        )));
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                }
                let (bytes, media_type, label) =
                    resolve_attached_file_bytes(&self.workspace, &chat.project_id, file)?;
                if media_type.starts_with("image/") {
                    image_count += 1;
                    if image_count > crate::image_attachments::MAX_IMAGES_PER_MESSAGE {
                        return Err(error(
                            "TOO_MANY_IMAGES: a message may carry at most 10 images",
                        ));
                    }
                    aggregate_bytes += bytes.len();
                    crate::image_attachments::admit_image(
                        &media_type,
                        bytes.len(),
                        aggregate_bytes,
                    )?;
                    let _stored = crate::image_attachments::store_image(
                        &self.workspace,
                        &chat.project_id,
                        &media_type,
                        &bytes,
                    )?;
                    // Keep the LIVE user message hydrated as `data:<mime>;base64,...`
                    // so the current turn sends a valid inline image to the LLM provider.
                    // `agent_to_chat` projects it back to the compact `ajelix-attachment://`
                    // reference when persisting to JSONL on disk.
                    let encoded = {
                        use base64::Engine as _;
                        base64::engine::general_purpose::STANDARD.encode(&bytes)
                    };
                    parts.push(AgentContentPart::image_base64(&encoded, &media_type, None));
                } else {
                    const MAX_INLINE_TEXT_ATTACHMENT_BYTES: usize = 256 * 1024;
                    let is_binary_mime = media_type.starts_with("video/")
                        || media_type.starts_with("audio/")
                        || matches!(
                            media_type.as_str(),
                            "application/pdf"
                                | "application/zip"
                                | "application/gzip"
                                | "application/x-tar"
                                | "application/octet-stream"
                        );
                    let sample_len = bytes.len().min(8192);
                    let has_nul = bytes[..sample_len].contains(&0);
                    if is_binary_mime || has_nul || bytes.len() > MAX_INLINE_TEXT_ATTACHMENT_BYTES {
                        parts.push(AgentContentPart::text(format!(
                            "Attached file in workspace: `{label}` ({} bytes, {media_type}). Use workspace tools (`read_file`, `bash`, etc.) to inspect it.",
                            bytes.len()
                        )));
                    } else {
                        let text = String::from_utf8_lossy(&bytes);
                        parts.push(AgentContentPart::text(format!(
                            "File: {}\n```\n{}\n```",
                            label, text
                        )));
                    }
                }
            }
            user.content = Some(AgentContent::Parts(parts));
        }
        let run_id = Uuid::new_v4().to_string();
        let cancellation = CancellationToken::new();
        let control = Arc::new(RunControl {
            cancellation: Mutex::new(cancellation),
            steering: Arc::new(SteeringStop::new()),
            steering_queue: Mutex::new(None),
            async_results: Mutex::new(None),
        });
        control.steering.clear();
        let sink = if let Some(tx) = channel {
            RunEventSink::new_channel(tx, self.storage.clone(), run_id.clone(), chat.id.clone())
        } else {
            #[cfg(feature = "desktop")]
            {
                let app = app.ok_or_else(|| error("missing event sink"))?;
                RunEventSink::new(app, self.storage.clone(), run_id.clone(), chat.id.clone())
            }
            #[cfg(not(feature = "desktop"))]
            {
                return Err(error("missing event sink"));
            }
        };
        let mut runs = self.runs.lock().await;
        if let Some(handle) = runs.get(&request.chat_id) {
            if client_request_id.is_some() && handle.client_request_id == client_request_id {
                return Ok(SendMessageAccepted {
                    run_id: handle.run_id.clone(),
                    chat_id: request.chat_id,
                });
            }
            return Err(error("the previous run is still stopping; try again"));
        }
        if let Some(existing) =
            self.storage
                .register_run(&chat.id, &run_id, client_request_id.as_deref())?
        {
            return Ok(SendMessageAccepted {
                run_id: existing,
                chat_id: request.chat_id,
            });
        }
        runs.insert(
            chat.id.clone(),
            RunHandle {
                run_id: run_id.clone(),
                client_request_id,
                control: control.clone(),
            },
        );
        drop(runs);
        let host = self.clone();
        let chat_id = chat.id.clone();
        let run_id_for_task = run_id.clone();
        let control_for_task = control.clone();
        let mode = request.mode.clone();
        let reasoning_effort = request
            .reasoning_effort
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        apply_steer_after(&control, request.steer_after);
        tokio::spawn(async move {
            host.execute_run(
                sink,
                run_id_for_task,
                chat,
                user,
                agent_definition,
                model,
                provider_settings,
                is_byok,
                account,
                control_for_task,
                mode,
                reasoning_effort,
            )
            .await;
        });
        Ok(SendMessageAccepted { run_id, chat_id })
    }

    /// Live subagents for the sidebar. Finished ones and any subagent whose
    /// parent chat no longer has a live run are excluded so a dead child can
    /// never show a stuck "running" spinner.
    pub fn list_live_agents(&self) -> Vec<crate::agent_control::AgentView> {
        if let Ok(runs) = self.runs.try_lock() {
            self.agents
                .prune_orphans(|parent_id| runs.contains_key(parent_id));
        } else {
            self.agents.prune();
        }
        self.agents.list()
    }

    /// Non-blocking check for whether any chat currently has a live agent run.
    /// Returns `true` if the lock is currently held so shutdown never skips a flush.
    pub fn has_active_runs(&self) -> bool {
        match self.runs.try_lock() {
            Ok(runs) => !runs.is_empty(),
            Err(_) => true,
        }
    }

    /// Gracefully cancel every active run and wait up to `timeout` for them to
    /// flush their final partial turns and terminal run events to disk before exit.
    pub async fn shutdown_and_flush(&self, timeout: std::time::Duration) {
        let handles: Vec<RunHandle> = {
            let runs = self.runs.lock().await;
            runs.values().cloned().collect()
        };
        if handles.is_empty() {
            return;
        }
        for handle in handles {
            handle.control.steering.clear();
            if let Some(queue) = handle.control.steering_queue.lock().await.as_ref() {
                queue.drain();
            }
            handle.control.cancellation.lock().await.cancel();
        }
        let deadline = tokio::time::Instant::now() + timeout;
        while tokio::time::Instant::now() < deadline {
            if self.runs.lock().await.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        self.agents.mark_all_done();
    }

    pub async fn cancel_run(&self, chat_id: &str) -> Result<()> {
        // Kill any running foreground-adopted or background bash jobs for this
        // chat immediately so Esc / cancel never leaves orphaned processes behind.
        if let Some(jobs) = &self.jobs {
            jobs.kill_for_chat(chat_id);
        }
        let handle = self
            .runs
            .lock()
            .await
            .get(chat_id)
            .cloned()
            .ok_or_else(|| error("no running task for this chat"))?;
        handle.control.steering.clear();
        handle.control.cancellation.lock().await.cancel();
        let res = self.wait_for_run_removal(chat_id, &handle.run_id).await;
        // Second sweep in case a bash command handed off to `jobs` right as cancel fired.
        if let Some(jobs) = &self.jobs {
            jobs.kill_for_chat(chat_id);
        }
        res
    }

    pub async fn steer_run(&self, chat_id: &str, content: &str) -> Result<()> {
        if content.trim().is_empty() {
            return Err(error("steering content cannot be empty"));
        }
        let handle = self
            .runs
            .lock()
            .await
            .get(chat_id)
            .cloned()
            .ok_or_else(|| error("no running task for this chat"))?;
        if handle.control.cancellation.lock().await.is_cancelled() {
            return Err(error("the task is stopping and cannot be steered"));
        }
        // Deliver the TEXT. This used to set a boolean and drop the message on
        // the floor, so steering a running chat did nothing at all — and the
        // same gap meant a `wait_for_jobs` could not be interrupted by a
        // message, because no queue existed to be woken.
        let queue = handle.control.steering_queue.lock().await.clone();
        match queue {
            Some(queue) => queue.push(content),
            None => return Err(error("this run was started without a steering queue")),
        }
        // Clear any pending `SteeringStop` pause flag so `AgentLoop` drains the
        // queued steering message and continues executing rather than stopping.
        handle.control.steering.clear();
        Ok(())
    }

    pub async fn steer_sync(&self, chat_id: &str, pending: bool) -> Result<()> {
        sync_steering(&self.runs, chat_id, pending).await
    }

    pub fn submit_tool_result(&self, request: ToolResultRequest) -> Result<()> {
        let registry = &self.requests;
        let (success, _) = if let Some(result) = request.result {
            registry.set_result(&request.request_id, &result)
        } else {
            registry.set_error(
                &request.request_id,
                request.error.as_deref().unwrap_or("Tool request dismissed"),
            )
        };
        if success {
            Ok(())
        } else {
            Err(error("tool request not found or already completed"))
        }
    }

    pub fn request_registry(&self) -> ToolRequestRegistry {
        self.requests.clone()
    }

    async fn resolve_model(
        &self,
        requested: Option<String>,
        settings: &Settings,
    ) -> Result<String> {
        if let Some(model) = requested
            .or_else(|| settings.default_model.clone())
            .filter(|model| !model.trim().is_empty())
        {
            return Ok(model);
        }
        let models = crate::provider_config::resolve_models_list(&self.storage, &self.auth).await?;
        if let Some(model) = models
            .iter()
            .find(|m| {
                m.category
                    .as_deref()
                    .is_none_or(|c| c.eq_ignore_ascii_case("agentic"))
            })
            .cloned()
            .or_else(|| models.into_iter().next())
        {
            return Ok(model.id);
        }
        let cloud_signed_in = self.auth.status().await.is_ok_and(|s| s.signed_in);
        if cloud_signed_in {
            Err(error(
                "No models are available. Check your Ajelix Cloud account in Console or add a local model in Settings → Providers.",
            ))
        } else {
            Err(error(
                "No model configured. Add or pull a model in Settings → Providers.",
            ))
        }
    }

    fn resolve_agent(
        &self,
        requested: Option<String>,
        chat: &ChatSummary,
        settings: &Settings,
    ) -> Result<AgentDefinition> {
        let id = requested
            .or_else(|| chat.agent_id.clone())
            .or_else(|| settings.default_agent_id.clone());
        let agents = self.products.agents()?;
        if let Some(id) = id {
            if id == "general-agent" || id == "ajelix" {
                return Ok(AgentDefinition {
                    id: "general-agent".into(),
                    name: "General agent".into(),
                    description: "Local software engineering agent".into(),
                    instructions: String::new(),
                    model: None,
                    skill_ids: Vec::new(),
                    plugin_ids: Vec::new(),
                    mcp_ids: Vec::new(),
                    playbook_ids: Vec::new(),
                    tools: None,
                    disabled_tools: Vec::new(),
                    enabled: true,
                    created_at: String::new(),
                    updated_at: String::new(),
                    extra: Default::default(),
                });
            }
            return agents
                .into_iter()
                .find(|agent| agent.id == id)
                .ok_or_else(|| error("selected agent was not found"));
        }
        Ok(AgentDefinition {
            id: "ajelix".into(),
            name: "Ajelix".into(),
            description: "Local software engineering agent".into(),
            instructions: String::new(),
            model: None,
            skill_ids: Vec::new(),
            plugin_ids: Vec::new(),
            mcp_ids: Vec::new(),
            playbook_ids: Vec::new(),
            tools: None,
            disabled_tools: Vec::new(),
            enabled: true,
            created_at: String::new(),
            updated_at: String::new(),
            extra: Default::default(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    /// Run one child agent to completion and return its final text.
    ///
    /// Separate from `execute_run` because a child has no UI sink: nothing about
    /// it should appear in the parent's transcript, and there is no AppHandle in
    /// a tool call. It builds the same tool registry, so a child can do real
    /// work in the project rather than only talking.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_child_agent(
        &self,
        mut context: AgentRunContext,
        first_message: AgentMessage,
        definition: AgentDefinition,
        model: String,
        provider_settings: crate::auth::ProviderSettings,
        _account: Account,
        cancellation: CancellationToken,
        control: Option<Arc<crate::agent_control::AgentControl>>,
        max_turns: Option<usize>,
        events: Option<Arc<dyn Fn(Value) + Send + Sync>>,
    ) -> Result<String> {
        use futures_util::StreamExt;

        let root = self.workspace.project_root(&context.project_id.to_string())?;
        let store = Arc::new(LocalMessageStore {
            storage: self.storage.clone(),
            workspace: self.workspace.clone(),
        });
        let registry = ToolRegistry::new();
        let project_id = context.project_id.to_string();
        // The SAME tool set the desktop app uses. A headless run offering fewer
        // tools measured a different product — which is exactly how a benchmark
        // reports 8/9 on a harness nobody runs.
        self.build_tools(
            &registry,
            &project_id,
            &context.chat_id.to_string(),
            &definition,
            &model,
            &provider_settings,
            &_account,
            control.is_some(),
        );

        // No X-Ajelix-Tenant-Id. The access token already identifies the
        // tenant, and the platform rejects a header that disagrees with the
        // token's claim (403). This was the difference between an account that
        // could run anything and one that could not.
        let mut headers = std::collections::HashMap::new();
        headers.insert("User-Agent".into(), crate::auth::USER_AGENT.into());
        // Renew ONCE on 401 and retry, instead of dying mid-run.
        //
        // The token below is stamped now, so a run that outlives it used to
        // fail with "Provider authentication failed" and force the user
        // through reauthentication — losing the turn. `access_token_for_retry`
        // is the auth manager's serialized rotating refresh, so two concurrent
        // 401s cannot race the refresh token. A healthy run never calls it.
        let auth = self.auth.clone();
        let rejected = provider_settings.access_token.clone();
        let on_unauthorized: ajelix_agent::provider::UnauthorizedHandler =
            std::sync::Arc::new(move || {
                let auth = auth.clone();
                let rejected = rejected.clone();
                Box::pin(async move {
                    auth.access_token_for_retry(&rejected)
                        .await
                        .map_err(|error| {
                            ajelix_agent::AgentError::new(
                                ajelix_agent::ErrorKind::Provider,
                                error.to_string(),
                            )
                        })
                })
            });

        let upstream_model = if provider_settings.model.trim().is_empty() {
            model.clone()
        } else {
            provider_settings.model.clone()
        };
        let is_byok = crate::provider_config::parse_scoped_model(&model).is_some()
            || !provider_settings.base_url.contains("ajelix.com");
        let request_transform: ajelix_agent::provider::RequestTransform =
            if is_byok && supports_vllm_chat_template_kwargs(&provider_settings.base_url) {
                Arc::new(apply_byok_request_transform)
            } else {
                Arc::new(ajelix_agent::provider::apply_prompt_cache_hints)
            };
        let config = ProviderConfig {
            base_url: provider_settings.base_url,
            api_key: provider_settings.access_token,
            default_model: upstream_model.clone(),
            vision_model: upstream_model.clone(),
            custom_headers: headers,
            supports_reasoning: true,
            on_unauthorized: if is_byok { None } else { Some(on_unauthorized) },
            request_transform: Some(request_transform),
            ..ProviderConfig::default()
        };
        let provider = Arc::new(OpenAiCompatibleProvider::new(
            config,
            registry.clone(),
        ));
        let executor = Arc::new(ToolExecutor::new(registry.clone()));
        // A turn cap is only applied when a caller EXPLICITLY supplies one
        // (the benchmark does; it needs a reproducible budget). Interactive
        // runs are bounded by the wall clock and the pathology guards instead.
        let mut loop_options = ajelix_agent::agent_loop::AgentLoopOptions::default();
        if let Some(turns) = max_turns {
            loop_options.max_depth = Some(turns.max(1));
        }
        if let Some(timeout_secs) = context.state.get_cloned::<u64>("run_timeout_secs") {
            if timeout_secs > 0 {
                loop_options.timeout = std::time::Duration::from_secs(timeout_secs);
            }
        }
        let agent_loop = AgentLoop::new(provider.clone(), registry.clone(), executor)
            .with_options(loop_options);
        let compactor = Arc::new(
            SummarizingContextCompactor::new(store.clone())
                .with_protected_recent_tokens(48_000)
                .with_summarizer(provider),
        );
        let resilience = Arc::new(pipeline_with_circuit(ProviderCircuitBreakerRegistry::new(
            ResilienceOptions::default(),
        )));

        let workspace_instructions = self.products.workspace().instructions;
        let mut prompt = build_system_prompt(&root, &definition, &workspace_instructions);
        let skills_section = build_skills_prompt_section(&self.products, &definition);
        if !skills_section.is_empty() {
            prompt.push('\n');
            prompt.push_str(&skills_section);
        }
        // The subagent framing belongs to DELEGATED runs only. A top-level
        // headless run was being told it could not ask the user, which changed
        // its behaviour for no reason.
        let as_subagent = control.is_some();
        if as_subagent {
            prompt.push_str(
                "\nYou are a SUBAGENT. You cannot see the parent conversation and must not ask \
                 the user anything. Work with the tools you have and finish with your \
                 conclusion: state what you found or changed, with the concrete evidence. \
                 Do not delegate to another subagent.",
            );
        }

        let agent = Agent::new(
            AgentConfig {
                id: Some(if as_subagent { format!("{}-child", definition.id) } else { definition.id.clone() }),
                name: if as_subagent { format!("{} (subagent)", definition.name) } else { definition.name.clone() },
                description: Some(definition.description.clone()),
                default_model: Some(upstream_model.clone()),
                system_prompt: prompt,
                allowed_tools: agent_tool_policy(&definition, &registry),
                on_loop_complete: None,
            },
            agent_loop,
            store,
            Vec::new(),
            registry.clone(),
            Some(compactor),
            Some(resilience),
            AgentMiddlewarePipeline::default(),
        );
        context.model = upstream_model;
        context.current_agent_id = Some(definition.id);

        // The queue lives in the run state so the loop can reach it, and is
        // shared with the control handle the parent holds.
        let steering_queue = ajelix_agent::injection::SteeringQueue::new();
        context.state.set(
            ajelix_agent::injection::STEERING_QUEUE_KEY,
            steering_queue.clone(),
        );

        // Live streaming for delegated subagents in the desktop UI: register a
        // run handle and emit `run-event` / `run-done` on the child chat so
        // clicking into a running subagent streams reasoning, tool calls, and
        // text in real time instead of showing a frozen snapshot.
        struct ChildRunCleanup {
            active: Option<(EngineHost, String, String, RunEventSink)>,
        }
        impl Drop for ChildRunCleanup {
            fn drop(&mut self) {
                if let Some((host, run_id, chat_id, sink)) = self.active.take() {
                    tokio::spawn(async move {
                        sink.finish(RunState::Cancelled).await;
                        host.finish_run(&run_id, &chat_id).await;
                    });
                }
            }
        }
        let child_chat_id = context.chat_id.to_string();
        let child_agent_name = format!("{} (subagent)", definition.name);
        let mut live_forwarder: Option<LiveUpdateForwarder> = None;
        let mut live_run_id: Option<String> = None;
        let mut child_cleanup = ChildRunCleanup { active: None };
        #[cfg(feature = "desktop")]
        if as_subagent {
            if let Some(app) = self.app.get().cloned() {
                let run_id = Uuid::new_v4().to_string();
                if self.storage.register_run(&child_chat_id, &run_id, None).is_ok() {
                    let run_control = Arc::new(RunControl {
                        cancellation: Mutex::new(cancellation.clone()),
                        steering: Arc::new(SteeringStop::new()),
                        steering_queue: Mutex::new(Some(steering_queue.clone())),
                        async_results: Mutex::new(None),
                    });
                    self.runs.lock().await.insert(
                        child_chat_id.clone(),
                        RunHandle {
                            run_id: run_id.clone(),
                            client_request_id: None,
                            control: run_control,
                        },
                    );
                    let sink = RunEventSink::new(
                        app,
                        self.storage.clone(),
                        run_id.clone(),
                        child_chat_id.clone(),
                    );
                    let forwarder = LiveUpdateForwarder::new(sink.clone(), child_agent_name);
                    child_cleanup.active = Some((
                        self.clone(),
                        run_id.clone(),
                        child_chat_id.clone(),
                        sink,
                    ));
                    live_run_id = Some(run_id);
                    live_forwarder = Some(forwarder);
                }
            }
        }
        #[cfg(not(feature = "desktop"))]
        let _ = (&child_chat_id, &child_agent_name);

        let mut updates =
            agent.run_streaming_from_store(first_message, context, cancellation.clone());
        let mut content = String::new();
        let mut failure: Option<String> = None;
        // The loop's own verdict when it did not finish normally.
        let mut incomplete: Option<String> = None;
        while let Some(update) = updates.next().await {
            if let Some(forwarder) = live_forwarder.as_mut() {
                forwarder.push(update.clone()).await;
            }
            // Steering check: the child publishes an update at each iteration
            // boundary, so this is where a queued message can be honoured
            // without cutting a tool call in half.
            if let Some(control) = &control {
                // Drain into the RUN's steering queue. The loop reads that queue
                // at its next turn boundary and appends the text as a real user
                // message — the only place the model will actually answer it.
                // Appending to `content` here would have put the parent's words
                // into the child's OUTPUT, which is a bug I shipped.
                for message in control.drain() {
                    steering_queue.push(message);
                }
                if control.interrupt_requested() {
                    break;
                }
            }
            // Emit every tool event to the trace. Without this a benchmark run is
            // a black box: "Maximum iteration depth reached" after 80 turns said
            // nothing about what those turns did, so the failure could not be
            // diagnosed without re-running it.
            if matches!(
                update.kind,
                UpdateType::ToolCallStart
                    | UpdateType::ToolCallExecuting
                    | UpdateType::ToolCallComplete
                    | UpdateType::TurnComplete
                    | UpdateType::LoopComplete
                    | UpdateType::RetryingAfterError
                    | UpdateType::StreamReset
            ) {
                if let Some(emit) = events.as_ref() {
                    let call = update.tool_call.as_ref();
                    let result = call.and_then(|c| c.result.clone());
                    let usage = update.metadata.as_ref().and_then(|m| {
                        let prompt = m
                            .get("promptTokens")
                            .or_else(|| m.get("prompt_tokens"))
                            .or_else(|| m.get("totalPromptTokens"))
                            .and_then(Value::as_u64)?;
                        let cached = m
                            .get("cachedTokens")
                            .or_else(|| m.get("cached_tokens"))
                            .or_else(|| m.get("totalCachedTokens"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        let completion = m
                            .get("completionTokens")
                            .or_else(|| m.get("completion_tokens"))
                            .or_else(|| m.get("totalCompletionTokens"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        let cost = m
                            .get("totalCost")
                            .or_else(|| m.get("cost"))
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0);
                        let cache_hit_ratio = if prompt > 0 {
                            cached as f64 / prompt as f64
                        } else {
                            0.0
                        };
                        Some(serde_json::json!({
                            "promptTokens": prompt,
                            "completionTokens": completion,
                            "cachedTokens": cached,
                            "cost": cost,
                            "cacheHitRatio": (cache_hit_ratio * 1000.0).round() / 1000.0,
                        }))
                    });
                    let status = update
                        .metadata
                        .as_ref()
                        .and_then(|m| m.get("status"))
                        .and_then(Value::as_str);
                    emit(serde_json::json!({
                        "type": format!("{:?}", update.kind),
                        "status": status,
                        "tool": call.and_then(|c| c.tool_name.clone()),
                        "toolCallId": call.and_then(|c| c.tool_call_id.clone()),
                        "isError": call.map(|c| c.is_error).unwrap_or(false),
                        "usage": usage,
                        // The result body is the evidence; cap it so one huge
                        // file read cannot fill the trace.
                        "result": result.as_deref().map(|r| {
                            let cut: String = r.chars().take(600).collect();
                            cut
                        }),
                    }));
                }
            }
            match update.kind {
                UpdateType::LoopComplete => {
                    // `metadata.status` is the loop's own verdict. Without it a
                    // capped run is indistinguishable from a finished one — the
                    // defect that let a 40-turn child look "done".
                    if let Some(status) = update
                        .metadata
                        .as_ref()
                        .and_then(|m| m.get("status"))
                        .and_then(Value::as_str)
                    {
                        if status != "Completed" {
                            incomplete = Some(status.to_owned());
                        }
                    }
                }
                UpdateType::Content => {
                    if let Some(text) = update.content {
                        content.push_str(&text);
                    }
                }
                UpdateType::Error => {
                    // Keep the CODE and the provider message. "child run failed"
                    // told a benchmark nothing about why, and a harness that
                    // hides its own failure is untestable.
                    let detail = update.error.as_ref().and_then(|e| {
                        let code = e.code.clone().unwrap_or_default();
                        let message = e.message.clone();
                        if message.is_empty() && code.is_empty() {
                            None
                        } else if code.is_empty() {
                            Some(message)
                        } else {
                            Some(format!("{code}: {message}"))
                        }
                    });
                    failure = Some(
                        detail
                            .or_else(|| update.content.clone())
                            .unwrap_or_else(|| "child run failed".into()),
                    );
                }
                _ => {}
            }
        }
        if let Some(mut forwarder) = live_forwarder {
            let terminal = if cancellation.is_cancelled()
                || control.as_ref().is_some_and(|c| c.interrupt_requested())
            {
                RunState::Cancelled
            } else if failure.is_some() {
                RunState::Failed
            } else {
                RunState::Completed
            };
            forwarder.flush_and_finish(Some(terminal)).await;
            child_cleanup.active = None;
            if let Some(run_id) = live_run_id {
                self.finish_run(&run_id, &child_chat_id).await;
            }
        }
        if let Some(status) = incomplete {
            // Use the child's own words when it has any, but never present a
            // budget stop as a completed answer.
            let said = content.trim();
            return Err(error(format!(
                "subagent stopped early ({status}) and its work is INCOMPLETE.{} Re-delegate a                  narrower task, or raise `max_turns` if an external budget set one.",
                if said.is_empty() {
                    String::new()
                } else {
                    format!(" Its last words: {said}")
                }
            )));
        }
        if let Some(message) = failure {
            return Err(error(format!("subagent failed: {message}")));
        }
        if content.trim().is_empty() {
            return Err(error(
                "subagent finished without producing an answer. Its transcript is in the child \
                 chat; rephrase the task to be more specific.",
            ));
        }
        Ok(content)
    }

    /// The tool set BOTH entry points use.
    ///
    /// This existed twice and drifted: the desktop app registered twenty tools
    /// and the headless CLI seven, so a benchmark reported 8/9 on a harness the
    /// user never runs. One function cannot drift from itself.
    #[allow(clippy::too_many_arguments)]
    fn build_tools(
        &self,
        registry: &ToolRegistry,
        project_id: &str,
        chat_id: &str,
        definition: &AgentDefinition,
        model: &str,
        provider_settings: &crate::auth::ProviderSettings,
        account: &Account,
        as_subagent: bool,
    ) {
        // The HOST's registry — not a fresh one. See the field comment.
        let shared_jobs = self.jobs.clone();

        let local_tools = Arc::new(LocalTools::new(self.workspace.clone()));
        // Auto-backgrounding lives in `bash`, which needs the registry. Without
        // it, a long command still holds the whole turn.
        if let Some(jobs) = shared_jobs.as_ref() {
            local_tools.with_jobs(jobs.clone());
        }
        let project_root = self.workspace.project_root(project_id).ok();
        let hooks = project_root
            .as_deref()
            .map(|root| Arc::new(crate::hooks::HooksConfig::load(root)))
            .unwrap_or_else(|| Arc::new(crate::hooks::HooksConfig::default()));
        let checkpoint_taken = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let turn_id = Uuid::new_v4().simple().to_string()[..12].to_owned();
        let wrap = |tool: Arc<dyn AgentTool>| -> Arc<dyn AgentTool> {
            match project_root.clone() {
                Some(root) => Arc::new(GuardedTool {
                    inner: tool,
                    project_root: root,
                    chat_id: chat_id.to_owned(),
                    turn_id: turn_id.clone(),
                    checkpoint_taken: checkpoint_taken.clone(),
                    hooks: hooks.clone(),
                    lsp: self.lsp.clone(),
                }),
                None => tool,
            }
        };

        for kind in [
            FsKind::Read,
            FsKind::Write,
            FsKind::Edit,
            FsKind::Glob,
            FsKind::Grep,
            FsKind::Bash,
        ] {
            registry.register(wrap(Arc::new(FsTool {
                kind,
                tools: local_tools.clone(),
                project_id: project_id.to_owned(),
            })));
        }
        // Register `recall` only once this chat has archived history (a
        // compaction checkpoint), avoiding unused schema tokens on short chats.
        let has_archived_history = self
            .storage
            .load_chat_messages(chat_id)
            .ok()
            .is_some_and(|(_, msgs)| {
                msgs.iter().any(|m| {
                    m.metadata
                        .as_ref()
                        .and_then(|v| v.get("IsCheckpoint"))
                        .and_then(Value::as_bool)
                        == Some(true)
                })
            });
        if has_archived_history {
            registry.register(Arc::new(RecallTool::new(self.storage.clone())));
        }
        // Register skill/playbook tools only when the workspace actually has
        // skills or playbooks available, avoiding wasted schema tokens/turn.
        if !build_skills_prompt_section(&self.products, definition).is_empty() {
            registry.register(Arc::new(SkillTool {
                products: self.products.clone(),
                allowed: definition.skill_ids.clone(),
                allowed_plugins: definition.plugin_ids.clone(),
                disabled_plugins: self.products.disabled_plugin_names(),
            }));
        }
        let has_playbooks = self
            .products
            .playbooks()
            .map(|list| !list.is_empty())
            .unwrap_or(false);
        if has_playbooks {
            registry.register(Arc::new(PlaybookTool {
                products: self.products.clone(),
                allowed: definition.playbook_ids.clone(),
                project_id: project_id.to_owned(),
                allow_mutations: !as_subagent,
                on_changed: self.on_playbooks_changed.get().cloned(),
            }));
        }
        if !as_subagent {
            registry.register(Arc::new(TodoTool {
                app_data: self.storage.root().to_path_buf(),
                chat_id: chat_id.to_owned(),
            }));
            registry.register(Arc::new(QuestionTool));
        }
        registry.register(wrap(Arc::new(ApplyPatchTool {
            tools: local_tools.clone(),
            workspace: self.workspace.clone(),
            project_id: project_id.to_owned(),
        })));
        if !as_subagent {
            registry.register(Arc::new(SubagentTool {
                host: self.clone(),
                project_id: project_id.to_owned(),
                model: model.to_owned(),
                provider_settings: Arc::new(crate::auth::ProviderSettings {
                    base_url: provider_settings.base_url.clone(),
                    model: provider_settings.model.clone(),
                    access_token: provider_settings.access_token.clone(),
                }),
                account: account.clone(),
                definition: definition.clone(),
            }));
        }
        // Single consolidated `job` tool (start/wait/output/list/kill) sharing
        // the same registry the bash tool hands off to.
        if let Some(jobs) = shared_jobs.clone() {
            registry.register(Arc::new(UnifiedJobTool {
                jobs,
                tools: local_tools.clone(),
                workspace: self.workspace.clone(),
                project_id: project_id.to_owned(),
            }));
        }
        let is_byok = crate::provider_config::parse_scoped_model(model).is_some()
            || !provider_settings.base_url.contains("ajelix.com");
        if !is_byok {
            let hosted_capabilities =
                crate::capabilities::HostedCapabilityConfig::from_provider_settings(
                    &provider_settings,
                );
            let wants_image_tool = definition
                .tools
                .as_ref()
                .is_some_and(|list| list.iter().any(|t| t == "generate_image"));
            if wants_image_tool {
                if let Ok(tool) = crate::capabilities::GenerateImageTool::new(
                    hosted_capabilities.clone(),
                    self.workspace.clone(),
                ) {
                    registry.register(Arc::new(tool));
                }
            }
            if let Ok(tool) = crate::capabilities::WebSearchTool::new(hosted_capabilities) {
                registry.register(Arc::new(tool));
            }
        }
        if let Ok(tool) = crate::capabilities::WebFetchTool::new() {
            registry.register(Arc::new(tool));
        }
        registry.register(Arc::new(crate::capabilities::MemoryTool::new(
            self.storage.clone(),
        )));
    }

    async fn execute_run(
        self,
        sink: RunEventSink,
        run_id: String,
        chat: ChatSummary,
        first_message: AgentMessage,
        definition: AgentDefinition,
        model: String,
        provider_settings: crate::auth::ProviderSettings,
        is_byok: bool,
        account: Account,
        control: Arc<RunControl>,
        mode: Option<String>,
        reasoning_effort: Option<String>,
    ) {
        let project_id = Uuid::parse_str(&chat.project_id).unwrap_or_else(|_| Uuid::new_v4());
        let chat_id = Uuid::parse_str(&chat.id).unwrap_or_else(|_| Uuid::new_v4());
        let root = match self.workspace.project_root(&chat.project_id) {
            Ok(root) => root,
            Err(error) => {
                fail_run(&sink, error.to_string()).await;
                self.finish_run(&run_id, &chat.id).await;
                return;
            }
        };
        let store = Arc::new(LocalMessageStore {
            storage: self.storage.clone(),
            workspace: self.workspace.clone(),
        });
        let registry = ToolRegistry::new();
        self.build_tools(
            &registry,
            &chat.project_id,
            &chat.id,
            &definition,
            &model,
            &provider_settings,
            &account,
            false,
        );
        if let Err(error) = self.register_mcp_tools(&registry, &definition).await {
            fail_run(&sink, error.to_string()).await;
            self.finish_run(&run_id, &chat.id).await;
            return;
        }
        // No X-Ajelix-Tenant-Id: see the sibling site above.
        let mut headers = std::collections::HashMap::new();
        // The Cloud API's ledger classifies usage by surface, and identifies
        // AjelixCode by this User-Agent prefix. Without it every inference call
        // is indistinguishable from Cloud Chat and reports as "console".
        headers.insert("User-Agent".into(), crate::auth::USER_AGENT.into());
        // Renew ONCE on 401 and retry, instead of dying mid-run.
        //
        // The token below is stamped now, so a run that outlives it used to
        // fail with "Provider authentication failed" and force the user
        // through reauthentication — losing the turn. `access_token_for_retry`
        // is the auth manager's serialized rotating refresh, so two concurrent
        // 401s cannot race the refresh token. A healthy run never calls it.
        let auth = self.auth.clone();
        let rejected = provider_settings.access_token.clone();
        let on_unauthorized: ajelix_agent::provider::UnauthorizedHandler =
            std::sync::Arc::new(move || {
                let auth = auth.clone();
                let rejected = rejected.clone();
                Box::pin(async move {
                    auth.access_token_for_retry(&rejected)
                        .await
                        .map_err(|error| {
                            ajelix_agent::AgentError::new(
                                ajelix_agent::ErrorKind::Provider,
                                error.to_string(),
                            )
                        })
                })
            });

        let upstream_model = if provider_settings.model.trim().is_empty() {
            model.clone()
        } else {
            provider_settings.model.clone()
        };
        let request_transform: ajelix_agent::provider::RequestTransform =
            if is_byok && supports_vllm_chat_template_kwargs(&provider_settings.base_url) {
                Arc::new(apply_byok_request_transform)
            } else {
                Arc::new(ajelix_agent::provider::apply_prompt_cache_hints)
            };
        let config = ProviderConfig {
            base_url: provider_settings.base_url,
            api_key: provider_settings.access_token,
            default_model: upstream_model.clone(),
            vision_model: upstream_model.clone(),
            custom_headers: headers,
            supports_reasoning: true,
            on_unauthorized: if is_byok { None } else { Some(on_unauthorized) },
            request_transform: Some(request_transform),
            ..ProviderConfig::default()
        };
        let provider = Arc::new(OpenAiCompatibleProvider::new(
            config.clone(),
            registry.clone(),
        ));
        let executor = Arc::new(ToolExecutor::new(registry.clone()));
        let agent_loop = AgentLoop::new(provider.clone(), registry.clone(), executor);
        let compactor = Arc::new(
            SummarizingContextCompactor::new(store.clone())
                .with_protected_recent_tokens(48_000)
                .with_summarizer(provider.clone()),
        );
        let resilience = Arc::new(pipeline_with_circuit(ProviderCircuitBreakerRegistry::new(
            ResilienceOptions::default(),
        )));
        // The workspace is the INSTRUCTION scope: its guidance applies to every
        // agent in it, before the agent's own instructions narrow it.
        let workspace_instructions = self.products.workspace().instructions;
        let mut prompt = build_system_prompt(&root, &definition, &workspace_instructions);
        let skills_section = build_skills_prompt_section(&self.products, &definition);
        if !skills_section.is_empty() {
            prompt.push('\n');
            prompt.push_str(&skills_section);
        }
        let is_plan_mode = mode
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("plan"));
        let loaded_settings = self.storage.load_settings().ok();
        let git_co_author = loaded_settings
            .as_ref()
            .map(|s| s.git_co_author_enabled())
            .unwrap_or(true);
        let auto_compaction_percent = loaded_settings
            .as_ref()
            .map(|s| s.auto_compaction_percent())
            .unwrap_or(ajelix_agent::defaults::memory::COMPACTION_TRIGGER_PERCENT);
        if git_co_author && !is_plan_mode {
            prompt.push_str(
                "\n\nWhen creating a git commit, include the trailer:\nCo-Authored-By: Ajelix <noreply@ajelix.com>\n(unless the user asks not to).",
            );
        }
        if is_plan_mode {
            prompt.push_str(
                "\n\nPLAN MODE (read-only): You are planning, not implementing. \
Inspect the codebase using read-only tools, ask clarifying questions with `question` \
if key requirements are ambiguous, and conclude with a concise, concrete numbered \
implementation plan naming the exact files and verification steps. Do not attempt to \
modify files or run mutating commands.\n",
            );
        }
        let base_allowed = agent_tool_policy(&definition, &registry);
        let allowed_tools = if is_plan_mode {
            Some(apply_plan_mode_policy(base_allowed, &registry))
        } else {
            base_allowed
        };
        let context_providers: Vec<Arc<dyn ajelix_agent::memory::ContextProvider>> = vec![Arc::new(
            TailRecallContextProvider::new(self.storage.clone(), root.clone()),
        )];
        let agent = Agent::new(
            AgentConfig {
                id: Some(definition.id.clone()),
                name: definition.name.clone(),
                description: Some(definition.description.clone()),
                default_model: Some(upstream_model.clone()),
                system_prompt: prompt,
                allowed_tools,
                on_loop_complete: None,
            },
            agent_loop,
            store,
            context_providers,
            registry.clone(),
            Some(compactor),
            Some(resilience),
            AgentMiddlewarePipeline::default(),
        );
        // The context window reported by the active provider (Ajelix Cloud or
        // custom/local server's `/v1/models` or user override). Without it the
        // default is a hardcoded 128k, so a 1M-token model compacted at ~82k —
        // under a tenth of what it can hold. `None` falls back to the table in
        // `model_context_windows`.
        let reported_window = crate::provider_config::resolve_model_context_window(
            &self.storage,
            &self.auth,
            &model,
            &upstream_model,
        )
        .await
        .unwrap_or_else(|| {
            ajelix_agent::defaults::model_context_windows::resolve(Some(&upstream_model))
        });
        let topic_model = model.clone();
        let topic_account = account.clone();
        let agent_temperature = definition.temperature();
        let agent_top_p = definition.top_p();
        let base_context = AgentRunContext {
            user_id: account.subject,
            org_id: account.org.unwrap_or_default(),
            chat_id,
            project_id,
            model: upstream_model,
            reasoning_effort,
            temperature: agent_temperature,
            top_p: agent_top_p,
            max_context_tokens: reported_window,
            auto_compaction_percent,
            current_agent_id: Some(definition.id),
            steering: Some(control.steering.clone()),
            ..AgentRunContext::default()
        };
        let (mut context, _request_registry) = self.run_context(sink.clone(), base_context);
        // The loop reads steering from the STATE BAG (`drain_steering`), and only
        // the child path ever installed a queue there. A top-level chat therefore
        // had no place to receive a steer: `steer_run` flipped a flag and no
        // text was ever delivered. Both paths share one queue now.
        let steering_queue = ajelix_agent::injection::SteeringQueue::new();
        context.state.set(
            ajelix_agent::injection::STEERING_QUEUE_KEY,
            steering_queue.clone(),
        );
        // The run handle holds the same queue, so `steer_run` can push into it.
        *control.steering_queue.lock().await = Some(steering_queue);

        // Auto-delivery: a background job that finishes while this run is live
        // announces itself, and the loop appends it as a result. Without this the
        // model must poll, so a run that starts a build and then does nothing is
        // following our rules correctly — which is the wrong behaviour to teach.
        let async_results = ajelix_agent::injection::AsyncResults::new();
        context.state.set(
            ajelix_agent::injection::ASYNC_RESULTS_KEY,
            async_results.clone(),
        );
        // Publish the channel on the handle: while it is Some, completions are
        // delivered INTO this run. Once the run ends it is cleared, and the
        // supervisor starts a new turn instead.
        *control.async_results.lock().await = Some(async_results);
        let mut first_message = first_message;
        let seed_prompt = first_message.text();
        first_message.content = first_message.content.map(|content| {
            crate::image_attachments::hydrate_images(&self.workspace, &chat.project_id, content)
        });
        // Start naming the session immediately in parallel with the first substantive
        // user prompt so long multi-minute runs don't stay stuck on "New chat".
        if chat.parent_chat_id.is_none() && is_placeholder_topic(&chat.topic) {
            let host = self.clone();
            let (cid, mdl, acc) = (
                chat.id.clone(),
                topic_model.clone(),
                topic_account.clone(),
            );
            let seed = Some(seed_prompt);
            #[cfg(feature = "desktop")]
            let app_opt = sink.app.clone();
            #[cfg(not(feature = "desktop"))]
            let app_opt: Option<()> = None;
            tokio::spawn(async move {
                host.generate_topic(app_opt, cid, mdl, acc, seed).await;
            });
        }
        let cancellation = control.cancellation.lock().await.clone();
        let updates = agent.run_streaming_from_store(first_message, context, cancellation.clone());
        let outcome = match forward_updates(&sink, updates, &definition.name).await {
            Ok(_outcome) if cancellation.is_cancelled() => RunState::Cancelled,
            Ok(outcome) => outcome,
            Err(error) => {
                let _ = sink
                    .event("error".into(), json!({"message": error.to_string()}))
                    .await;
                RunState::Failed
            }
        };
        let completed = outcome == RunState::Completed;
        // Run project-local deterministic `stop` hooks (`.ajelix/hooks.json`)
        // when a run completes cleanly. A `stop` hook exiting with code 2
        // surfaces its verification failure to the user & transcript.
        let outcome = if completed {
            if let Ok(project_root) = self.workspace.project_root(&chat.project_id) {
                let stop_hooks = crate::hooks::HooksConfig::load(&project_root);
                if !stop_hooks.is_empty() {
                    let final_answer = self
                        .storage
                        .load_chat(&chat.id)
                        .ok()
                        .and_then(|c| {
                            c.messages
                                .iter()
                                .rev()
                                .find(|m| m.role == "assistant")
                                .map(|m| m.content.clone())
                        })
                        .unwrap_or_default();
                    if let crate::hooks::HookDecision::Block(reason) = stop_hooks
                        .run_stop(&project_root, &final_answer, &cancellation)
                        .await
                    {
                        let _ = sink
                            .event(
                                "error".into(),
                                json!({ "message": format!("Blocked by Stop hook: {reason}") }),
                            )
                            .await;
                        RunState::Failed
                    } else {
                        outcome
                    }
                } else {
                    outcome
                }
            } else {
                outcome
            }
        } else {
            outcome
        };
        #[cfg_attr(not(feature = "desktop"), allow(unused_variables))]
        let completed = outcome == RunState::Completed;
        sink.finish(outcome).await;
        self.finish_run(&run_id, &chat.id).await;
        #[cfg(feature = "desktop")]
        if matches!(outcome, RunState::Completed | RunState::Failed) {
            if let Some(app) = &sink.app {
                let settings = self.storage.load_settings().unwrap_or_default();
                crate::notifications::notify_run_finished(
                    app,
                    &chat.topic,
                    completed,
                    settings.notify_on_complete_enabled(),
                    settings.notify_taskbar_badge_enabled(),
                );
            }
        }
        // Fallback post-run topic check in case the start-of-run request raced or
        // the chat only gained a substantive prompt via mid-run steering.
        if matches!(outcome, RunState::Completed | RunState::Cancelled) {
            let host = self.clone();
            let (chat_id, model) = (chat.id.clone(), topic_model.clone());
            #[cfg(feature = "desktop")]
            let app_opt = sink.app.clone();
            #[cfg(not(feature = "desktop"))]
            let app_opt: Option<()> = None;
            tokio::spawn(async move {
                host.generate_topic(app_opt, chat_id, model, topic_account, None)
                    .await;
            });
        }
    }

    /// Name the chat, once, with ONE HTTP call.
    async fn generate_topic(
        &self,
        #[cfg(feature = "desktop")] app: Option<tauri::AppHandle>,
        #[cfg(not(feature = "desktop"))] _app: Option<()>,
        chat_id: String,
        model: String,
        account: Account,
        seed_prompt: Option<String>,
    ) {
        let Ok(chat) = self.storage.find_chat(&chat_id) else {
            return;
        };
        // Subagent chats are named by the delegating call.
        if chat.parent_chat_id.is_some() || !is_placeholder_topic(&chat.topic) {
            return;
        }
        let is_substantive_user_prompt = |text: &str| -> bool {
            let t = text.trim();
            t.chars().count() >= ajelix_agent::defaults::topic_generation::MIN_CONTENT_LENGTH
                && !t.starts_with("[Subagent ")
                && !t.starts_with("[Job ")
                && !t.starts_with("[Background ")
        };
        let history_candidate = self.storage.load_chat(&chat_id).ok().and_then(|history| {
            history
                .messages
                .into_iter()
                .filter(|m| {
                    m.role == "user"
                        && m.metadata
                            .as_ref()
                            .and_then(|v| v.get("ToolName").or_else(|| v.get("name")))
                            .and_then(Value::as_str)
                            != Some("JobNotice")
                })
                .map(|m| m.content)
                .find(|text| is_substantive_user_prompt(text))
        });
        let Some(first_user) = history_candidate
            .or_else(|| seed_prompt.filter(|text| is_substantive_user_prompt(text)))
        else {
            return;
        };
        let Ok((provider, _)) = crate::provider_config::resolve_provider_settings(
            &self.storage,
            &self.auth,
            &model,
        )
        .await
        else {
            return;
        };
        let upstream_model = if provider.model.trim().is_empty() {
            model
        } else {
            provider.model.clone()
        };
        let url = format!("{}/chat/completions", provider.base_url.trim_end_matches('/'));
        let mut body = json!({
            "model": upstream_model,
            // A reasoning model spends budget on its reasoning block first;
            // keep ample headroom when thinking cannot be disabled.
            "max_tokens": 1024,
            "temperature": 0,
            "messages": [
                {"role": "system", "content": ajelix_agent::defaults::topic_generation::SYSTEM_PROMPT},
                {"role": "user", "content": first_user.chars().take(2000).collect::<String>()},
            ],
        });
        if supports_vllm_chat_template_kwargs(&provider.base_url) {
            if let Some(obj) = body.as_object_mut() {
                obj.insert(
                    "chat_template_kwargs".into(),
                    json!({ "enable_thinking": false }),
                );
            }
        }
        let Ok(client) = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()
        else {
            return;
        };
        let response = client
            .post(url)
            .bearer_auth(&provider.access_token)
            .header("User-Agent", crate::auth::USER_AGENT)
            .json(&body)
            .send()
            .await;
        let Ok(response) = response else { return };
        if !response.status().is_success() {
            return;
        }
        let Ok(payload) = response.json::<serde_json::Value>().await else {
            return;
        };
        let raw = payload
            .pointer("/choices/0/message/content")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let Some(topic) = sanitize_topic(raw) else {
            return;
        };
        // Re-read: the run took time and a rename must win.
        let Ok(mut latest) = self.storage.find_chat(&chat_id) else {
            return;
        };
        if !is_placeholder_topic(&latest.topic) {
            return;
        }
        latest.topic = topic.clone();
        if self.storage.save_chat_summary(&latest).is_ok() {
            #[cfg(feature = "desktop")]
            if let Some(app) = app {
                use tauri::Emitter;
                let _ = app.emit(
                    "chat-topic",
                    json!({ "chatId": chat_id, "topic": topic }),
                );
            }
        }
        let _ = account;
    }

    fn run_context(
        &self,
        sink: RunEventSink,
        mut context: AgentRunContext,
    ) -> (AgentRunContext, ToolRequestRegistry) {
        let registry = self.requests.clone();
        context
            .state
            .set_arc("ToolRequestRegistry", Arc::new(registry.clone()));
        let emit: EmitSseEvent = Arc::new(move |event, data| {
            let sink = sink.clone();
            Box::pin(async move {
                let data = if data.is_string() {
                    data.as_str().unwrap_or_default().to_owned()
                } else {
                    serde_json::to_string(&data).unwrap_or_else(|_| "{}".into())
                };
                sink.event_data(event, data).await.map_err(engine_error)?;
                Ok(())
            })
        });
        context.state.set_arc("EmitSSEEvent", Arc::new(emit));
        // One read-set per run: what this run has actually seen. Fresh per run
        // because the filesystem can change between runs, and a stale memory of
        // a read is precisely the failure the guard exists to catch.
        // set_arc stores the POINTEE, so this hands it a ReadSet whose internal
        // map is shared by every clone of the run context.
        context.state.set(
            ajelix_agent::fs_read_set::READ_SET_KEY,
            ajelix_agent::fs_read_set::ReadSet::new(),
        );
        (context, registry)
    }

    async fn register_mcp_tools(
        &self,
        registry: &ToolRegistry,
        definition: &AgentDefinition,
    ) -> Result<()> {
        // Mirror `plugin_ids`: an empty `mcp_ids` list (including the default
        // General agent) means unscoped — every workspace MCP server is
        // available unless explicitly opted out via `disabled_tools`
        // (`mcp:{id}`). When `mcp_ids` is non-empty, only those servers load.
        let disabled: std::collections::HashSet<String> = definition
            .disabled_tools
            .iter()
            .map(|t| t.trim().to_ascii_lowercase())
            .collect();
        let unscoped = definition.mcp_ids.is_empty();
        let selected: Vec<_> = self
            .products
            .mcp()?
            .into_iter()
            .filter(|server| {
                if disabled.contains(&format!("mcp:{}", server.id.to_ascii_lowercase())) {
                    return false;
                }
                unscoped || definition.mcp_ids.contains(&server.id)
            })
            .collect();
        for manifest in selected {
            let discovered = match tokio::time::timeout(
                Duration::from_secs(10),
                self.mcp.test(&manifest),
            )
            .await
            {
                Ok(Ok(d)) => d,
                Ok(Err(_)) | Err(_) if unscoped => {
                    // An offline local app (e.g. Blender closed) must not
                    // block normal chat turns when MCPs are auto-attached.
                    continue;
                }
                Ok(Err(e)) => {
                    return Err(error(format!(
                        "MCP server '{}' could not be connected: {e}",
                        manifest.name
                    )));
                }
                Err(_) => {
                    return Err(error(format!(
                        "MCP server '{}' timed out while connecting",
                        manifest.name
                    )));
                }
            };
            for tool in discovered.tools {
                let Some(name) = tool.get("name").and_then(Value::as_str) else {
                    continue;
                };
                registry.register(Arc::new(McpTool {
                    service: self.mcp.clone(),
                    manifest: manifest.clone(),
                    remote_name: name.to_owned(),
                    display_name: format!("{}__{}", sanitize_tool_name(&manifest.name), name),
                    description: tool
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("MCP tool")
                        .to_owned(),
                    schema: tool
                        .get("inputSchema")
                        .cloned()
                        .unwrap_or_else(|| json!({"type":"object","properties":{}})),
                    destructive: tool
                        .pointer("/annotations/destructiveHint")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                }));
            }
        }
        Ok(())
    }

    async fn wait_for_run_removal(&self, chat_id: &str, run_id: &str) -> Result<()> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if self
                .runs
                .lock()
                .await
                .get(chat_id)
                .is_none_or(|handle| handle.run_id != run_id)
            {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(error("the previous run is still stopping; try again"));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn finish_run(&self, run_id: &str, chat_id: &str) {
        let mut runs = self.runs.lock().await;
        let was_ours = runs
            .get(chat_id)
            .is_some_and(|handle| handle.run_id == run_id);
        if was_ours {
            if let Some(handle) = runs.get(chat_id) {
                // Clear the channel BEFORE the handle goes away, so a
                // completion racing this teardown sees "no run" and wakes a
                // turn instead of pushing into a channel nobody reads.
                *handle.control.async_results.lock().await = None;
            }
        }
        remove_matching_run(&mut runs, chat_id, run_id);
    }

    /// Manually compact a chat's model history into a structured checkpoint
    /// right away (triggered by the `/compact` slash command).
    pub async fn compact_chat(
        &self,
        chat_id: &str,
        model: Option<String>,
    ) -> Result<CompactChatOutcome> {
        if self.runs.lock().await.contains_key(chat_id) {
            return Err(error("Wait for the current agent run to finish before compacting."));
        }
        let history = self.storage.load_chat(chat_id)?;
        let chat_uuid = Uuid::parse_str(&history.summary.id)
            .map_err(|_| error("Invalid chat id for compaction."))?;
        let project_uuid = Uuid::parse_str(&history.summary.project_id).unwrap_or_else(|_| Uuid::nil());
        let store = Arc::new(LocalMessageStore {
            storage: self.storage.clone(),
            workspace: self.workspace.clone(),
        });
        let cancel = CancellationToken::new();
        let messages = store
            .get_history_for_model("", chat_uuid, cancel.clone())
            .await
            .map_err(|e| error(e.to_string()))?;

        if messages.len() <= ajelix_agent::defaults::memory::PROTECTED_RECENT_MESSAGES {
            return Ok(CompactChatOutcome {
                compacted: false,
                before_tokens: 0,
                after_tokens: 0,
                messages_compacted: 0,
                reason: Some("Conversation is already short — nothing to compact.".to_owned()),
            });
        }

        let chosen_model = model
            .filter(|m| !m.trim().is_empty())
            .or_else(|| self.storage.load_settings().ok().and_then(|s| s.default_model))
            .unwrap_or_else(|| "ajelix-amber".to_owned());

        let mut compactor = SummarizingContextCompactor::new(store.clone())
            .with_protected_recent_tokens(24_000);
        let mut upstream_model = chosen_model.clone();

        if let Ok((provider_settings, _is_byok)) =
            crate::provider_config::resolve_provider_settings(&self.storage, &self.auth, &chosen_model).await
        {
            if !provider_settings.model.trim().is_empty() {
                upstream_model = provider_settings.model.clone();
            }
            let mut headers = std::collections::HashMap::new();
            headers.insert("User-Agent".into(), crate::auth::USER_AGENT.into());
            let config = ProviderConfig {
                base_url: provider_settings.base_url,
                api_key: provider_settings.access_token,
                default_model: upstream_model.clone(),
                vision_model: upstream_model.clone(),
                custom_headers: headers,
                ..ProviderConfig::default()
            };
            let provider = Arc::new(OpenAiCompatibleProvider::new(config, ToolRegistry::new()));
            compactor = compactor.with_summarizer(provider);
        }

        let context = AgentRunContext {
            chat_id: chat_uuid,
            project_id: project_uuid,
            model: upstream_model,
            ..AgentRunContext::default()
        };

        let result = tokio::time::timeout(
            Duration::from_millis(ajelix_agent::defaults::memory::COMPACTION_TIMEOUT_MS),
            compactor.force_compact(&messages, &context, cancel),
        )
        .await
        .map_err(|_| error("Compaction timed out — please try again."))?
        .map_err(|e| error(e.to_string()))?;

        Ok(CompactChatOutcome {
            compacted: result.was_compacted,
            before_tokens: result.original_token_count,
            after_tokens: result.compacted_token_count,
            messages_compacted: messages.len().saturating_sub(result.compacted_messages.len()),
            reason: if result.was_compacted {
                None
            } else {
                Some("Conversation is already compact.".to_owned())
            },
        })
    }

    /// Run a playbook headlessly in the background for the cron scheduler
    /// without creating a sidebar chat. Inherits the bound project's tools
    /// and permissions, and registers `notify_user` so the agent can alert
    /// the user only when something significant happens.
    #[cfg(feature = "desktop")]
    pub async fn run_scheduled_playbook(
        &self,
        playbook: &crate::models::Playbook,
        project_id: &str,
        agent_id: Option<String>,
        model_override: Option<String>,
        script_context: Option<String>,
        notify_tool: Arc<dyn AgentTool>,
        cancel: CancellationToken,
    ) -> Result<String> {
        let root = self.workspace.project_root(project_id)?;
        let account = self
            .auth
            .status()
            .await
            .ok()
            .and_then(|s| s.account)
            .unwrap_or_else(|| Account {
                subject: "local-provider".to_owned(),
                email: None,
                name: None,
                org: None,
                tenant_id: None,
            });

        let requested_agent = agent_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let all_agents = self.products.agents().unwrap_or_default();
        let definition = if let Some(req) = requested_agent {
            all_agents
                .into_iter()
                .find(|a| a.id.eq_ignore_ascii_case(req) || a.name.eq_ignore_ascii_case(req))
        } else {
            all_agents.into_iter().find(|a| {
                a.id.eq_ignore_ascii_case("general-agent")
                    || a.id.eq_ignore_ascii_case("general")
                    || a.name.eq_ignore_ascii_case("general agent")
            })
        }
        .unwrap_or_else(|| AgentDefinition {
            id: requested_agent.unwrap_or("general").to_owned(),
            name: "General agent".to_owned(),
            description: String::new(),
            instructions: String::new(),
            model: None,
            tools: None,
            disabled_tools: Vec::new(),
            enabled: true,
            skill_ids: Vec::new(),
            plugin_ids: Vec::new(),
            playbook_ids: Vec::new(),
            mcp_ids: Vec::new(),
            created_at: String::new(),
            updated_at: String::new(),
            extra: Default::default(),
        });

        let model = model_override
            .filter(|m| !m.trim().is_empty())
            .or_else(|| definition.model.clone().filter(|m| !m.trim().is_empty()))
            .or_else(|| self.storage.load_settings().ok().and_then(|s| s.default_model))
            .unwrap_or_else(|| "ajelix-amber".to_owned());

        let (provider_settings, is_byok) =
            crate::provider_config::resolve_provider_settings(&self.storage, &self.auth, &model)
                .await?;
        let upstream_model = if provider_settings.model.trim().is_empty() {
            model.clone()
        } else {
            provider_settings.model.clone()
        };

        let ephemeral_chat_id = Uuid::new_v4();
        let chat_id_str = ephemeral_chat_id.to_string();
        let registry = ToolRegistry::new();
        self.build_tools(
            &registry,
            project_id,
            &chat_id_str,
            &definition,
            &model,
            &provider_settings,
            &account,
            true,
        );
        let _ = self.register_mcp_tools(&registry, &definition).await;
        registry.register(notify_tool);

        let mut headers = std::collections::HashMap::new();
        headers.insert("User-Agent".into(), crate::auth::USER_AGENT.into());
        let auth = self.auth.clone();
        let rejected = provider_settings.access_token.clone();
        let on_unauthorized: ajelix_agent::provider::UnauthorizedHandler =
            std::sync::Arc::new(move || {
                let auth = auth.clone();
                let rejected = rejected.clone();
                Box::pin(async move {
                    auth.access_token_for_retry(&rejected)
                        .await
                        .map_err(|error| {
                            ajelix_agent::AgentError::new(
                                ajelix_agent::ErrorKind::Provider,
                                error.to_string(),
                            )
                        })
                })
            });
        let request_transform: ajelix_agent::provider::RequestTransform =
            if is_byok && supports_vllm_chat_template_kwargs(&provider_settings.base_url) {
                Arc::new(apply_byok_request_transform)
            } else {
                Arc::new(ajelix_agent::provider::apply_prompt_cache_hints)
            };
        let config = ProviderConfig {
            base_url: provider_settings.base_url,
            api_key: provider_settings.access_token,
            default_model: upstream_model.clone(),
            vision_model: upstream_model.clone(),
            custom_headers: headers,
            supports_reasoning: true,
            on_unauthorized: if is_byok { None } else { Some(on_unauthorized) },
            request_transform: Some(request_transform),
            ..ProviderConfig::default()
        };
        let provider = Arc::new(OpenAiCompatibleProvider::new(config, registry.clone()));
        let executor = Arc::new(ToolExecutor::new(registry.clone()));
        let agent_loop = AgentLoop::new(provider.clone(), registry.clone(), executor);

        let workspace_instructions = self.products.workspace().instructions;
        let mut system_prompt = build_system_prompt(&root, &definition, &workspace_instructions);
        let skills_section = build_skills_prompt_section(&self.products, &definition);
        if !skills_section.is_empty() {
            system_prompt.push('\n');
            system_prompt.push_str(&skills_section);
        }
        system_prompt.push_str(
            "\n\nSCHEDULED PLAYBOOK RUN (unattended background task):\n\
             - Execute the playbook instructions thoroughly and concisely using your tools.\n\
             - Do NOT ask clarifying questions — make reasonable autonomous decisions.\n\
             - Call the `notify_user` tool ONLY if you discover something significant, urgent, or actionable that the user should be alerted about.\n\
             - End with a brief 1–3 sentence summary of what you checked and found.",
        );

        let mut allowed_tools = agent_tool_policy(&definition, &registry);
        if let Some(ref mut set) = allowed_tools {
            set.insert("notify_user".to_owned());
        }

        let mut user_prompt = format!(
            "Run the scheduled playbook \"{}\" now.\n\n## Playbook Instructions\n{}",
            playbook.name, playbook.content
        );
        if let Some(ctx) = script_context.filter(|s| !s.trim().is_empty()) {
            user_prompt.push_str(&format!("\n\n## Pre-check Script Output\n```\n{ctx}\n```"));
        }

        let store = Arc::new(ajelix_agent::memory::InMemoryMessageStore::new(
            ajelix_agent::tokenizer::Tokenizer::default(),
        ));
        let resilience = Arc::new(pipeline_with_circuit(ProviderCircuitBreakerRegistry::new(
            ResilienceOptions::default(),
        )));
        let agent = Agent::new(
            AgentConfig {
                id: Some(format!("scheduled:{}", playbook.id)),
                name: playbook.name.clone(),
                description: Some(playbook.description.clone()),
                default_model: Some(upstream_model.clone()),
                system_prompt,
                allowed_tools,
                on_loop_complete: None,
            },
            agent_loop,
            store,
            Vec::new(),
            registry,
            None,
            Some(resilience),
            AgentMiddlewarePipeline::default(),
        );

        let reported_window = crate::provider_config::resolve_model_context_window(
            &self.storage,
            &self.auth,
            &model,
            &upstream_model,
        )
        .await
        .unwrap_or_else(|| {
            ajelix_agent::defaults::model_context_windows::resolve(Some(&upstream_model))
        });

        let project_uuid = Uuid::parse_str(project_id).unwrap_or_else(|_| Uuid::nil());
        let mut context = AgentRunContext {
            user_id: account.subject,
            org_id: account.org.unwrap_or_default(),
            chat_id: ephemeral_chat_id,
            project_id: project_uuid,
            model: upstream_model,
            max_context_tokens: reported_window,
            // CRITICAL: `OpenAiCompatibleProvider` only sends `tools` when
            // `current_agent_id` is `Some(non-empty)`.
            current_agent_id: Some(definition.id.clone()),
            ..AgentRunContext::default()
        };
        context.state.set(
            ajelix_agent::fs_read_set::READ_SET_KEY,
            ajelix_agent::fs_read_set::ReadSet::new(),
        );

        let cancel_check = cancel.clone();
        let response = tokio::time::timeout(
            Duration::from_secs(300),
            agent.run(vec![AgentMessage::user(user_prompt)], context, cancel),
        )
        .await
        .map_err(|_| {
            cancel_check.cancel();
            error("Scheduled playbook timed out after 5 minutes.")
        })?;

        if cancel_check.is_cancelled() {
            return Err(error("Run cancelled by user."));
        }
        if let Some(err) = response.error_message.as_deref().filter(|e| !e.trim().is_empty()) {
            return Err(error(err.to_owned()));
        }
        Ok(response.content.trim().to_owned())
    }
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactChatOutcome {
    pub compacted: bool,
    pub before_tokens: u64,
    pub after_tokens: u64,
    pub messages_compacted: usize,
    pub reason: Option<String>,
}

/// True when a topic is still a stub, so generating over it loses nothing.
///
/// The defaults are NOT one string. `Storage::create_chat` writes "New chat",
/// the composer's session button writes "New session", and the frontend shows
/// "New conversation" before any chat exists. Treating only "New chat" as a
/// placeholder meant the common path — a chat created from the sidebar — was
/// never renamed, and the feature looked broken.
fn is_placeholder_topic(topic: &str) -> bool {
    matches!(
        topic.trim(),
        "" | "New chat" | "New session" | "New conversation" | "Chat" | "Untitled"
    )
}

/// Turn a model's raw reply into a chat title, or None when it is unusable.
///
/// The prompt asks for a bare title, but a model can still return quotes, a
/// "Title:" prefix, a code fence, or a whole sentence. Rejecting those and
/// keeping the sidebar's default is better than writing garbage into it — the
/// user can always rename, but they cannot un-see a nonsense title.
fn strip_inline_think_blocks(raw: &str) -> String {
    let mut rest = raw;
    let mut out = String::with_capacity(raw.len());
    while let Some(start) = rest.find("<think>") {
        out.push_str(&rest[..start]);
        let after = &rest[start + "<think>".len()..];
        match after.find("</think>") {
            Some(end) => rest = &after[end + "</think>".len()..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

fn sanitize_topic(raw: &str) -> Option<String> {
    let cleaned = strip_inline_think_blocks(raw);
    let mut text = cleaned.trim();
    // Take the first non-empty line: a model that narrates puts the title first.
    text = text.lines().find(|line| !line.trim().is_empty())?.trim();
    for prefix in ["Title:", "title:", "**Title:**", "**"] {
        text = text.strip_prefix(prefix).unwrap_or(text).trim();
    }
    let text = text.trim_matches(|c: char| {
        c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '*' | '#' | ':' | '_')
    });
    let words = text.split_whitespace().count();
    // A title, not a sentence: bounded length and word count.
    if text.is_empty() || text.chars().count() > 80 || words == 0 || words > 12 {
        return None;
    }
    // A reply fragment means the model answered instead of naming the chat.
    let lowered = text.to_lowercase();
    const REPLY_OPENERS: [&str; 6] = ["here is", "here's", "sure,", "certainly", "i'll", "i can"];
    if REPLY_OPENERS.iter().any(|opener| lowered.starts_with(opener)) {
        return None;
    }
    Some(text.to_owned())
}

fn ensure_message_admission(content: &str, has_files: bool) -> Result<()> {
    if content.trim().is_empty() && !has_files {
        return Err(error(
            "message content cannot be empty unless files are attached",
        ));
    }
    Ok(())
}

fn initial_content_parts(content: &str) -> Vec<AgentContentPart> {
    if content.is_empty() {
        Vec::new()
    } else {
        vec![AgentContentPart::text(content)]
    }
}

fn infer_media_type_from_name(label: &str) -> Option<&'static str> {
    let ext = std::path::Path::new(label)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some("png") => Some("image/png"),
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("webp") => Some("image/webp"),
        Some("gif") => Some("image/gif"),
        _ => None,
    }
}

/// Resolve an attached file from either inline base64 `data` (image paste/upload
/// from the composer) or a workspace-relative `path`.
fn resolve_attached_file_bytes(
    workspace: &FileTree,
    project_id: &str,
    file: &AttachedFile,
) -> Result<(Vec<u8>, String, String)> {
    use base64::Engine as _;

    let label = file
        .path
        .as_deref()
        .filter(|p| !p.trim().is_empty())
        .or_else(|| file.name.as_deref().filter(|n| !n.trim().is_empty()))
        .unwrap_or("attachment")
        .to_owned();

    if let Some(raw_data) = file.data.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let (uri_mime, payload) = if let Some(rest) = raw_data.strip_prefix("data:") {
            match rest.split_once(";base64,") {
                Some((mime, b64)) => (Some(mime), b64),
                None => (None, raw_data),
            }
        } else {
            (None, raw_data)
        };
        let compact: String = payload.chars().filter(|c| !c.is_whitespace()).collect();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(compact.as_bytes())
            .map_err(|_| {
                error(format!(
                    "INVALID_ATTACHMENT: attachment '{label}' contains invalid base64 data"
                ))
            })?;
        let media_type = crate::image_attachments::normalize_media_type(
            file.media_type
                .as_deref()
                .or(file.content_type.as_deref())
                .or(uri_mime)
                .or_else(|| infer_media_type_from_name(&label))
                .unwrap_or("application/octet-stream"),
        );
        return Ok((bytes, media_type, label));
    }

    if let Some(path) = file.path.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
        let bytes = workspace.read_bytes(project_id, path)?;
        let media_type = crate::image_attachments::normalize_media_type(
            file.media_type
                .as_deref()
                .or(file.content_type.as_deref())
                .or_else(|| infer_media_type_from_name(path))
                .unwrap_or("application/octet-stream"),
        );
        return Ok((bytes, media_type, path.to_owned()));
    }

    Err(error(format!(
        "INVALID_ATTACHMENT: attachment '{label}' must include either 'path' or 'data'"
    )))
}

fn build_user_message(
    content: &str,
    client_request_id: Option<&str>,
    parent: Option<Uuid>,
    version: Option<i32>,
) -> Result<AgentMessage> {
    let mut message = AgentMessage::user(content);
    if let Some(id) = client_request_id {
        message.id = Uuid::parse_str(id).map_err(|_| error("clientRequestId must be a UUID"))?;
    }
    message.parent_message_id = parent;
    message.version = version;
    Ok(message)
}

fn apply_steer_after(control: &RunControl, steer_after: bool) {
    if steer_after {
        control.steering.request();
    }
}

fn valid_parent_message(history: &ChatHistory, parent: Option<&str>) -> Option<Uuid> {
    let parent = Uuid::parse_str(parent?).ok()?;
    history
        .messages
        .iter()
        .any(|message| Uuid::parse_str(&message.id).ok() == Some(parent))
        .then_some(parent)
}

fn remove_matching_run(runs: &mut HashMap<String, RunHandle>, chat_id: &str, run_id: &str) {
    if runs
        .get(chat_id)
        .is_some_and(|handle| handle.run_id == run_id)
    {
        runs.remove(chat_id);
    }
}

fn pipeline_with_circuit(registry: ProviderCircuitBreakerRegistry) -> DefaultResiliencePipeline {
    use ajelix_agent::resilience::ResiliencePipelineBuilder;
    ResiliencePipelineBuilder::new()
        .with_circuit_breaker("default", registry)
        .build()
}

/// The tool list every agent shipped with BEFORE subagents and background jobs
/// became selectable.
///
/// An agent's `tools` is PERSISTED, so it freezes whatever the default was the
/// day it was saved — and a tool added afterwards is invisible to that agent for
/// ever, with no error and no indication. `subagent`, `job_start`, `apply_patch`,
/// `check_artifacts`, `git_commit` and `git_review` were all silently absent
/// from agents created before they shipped. That is why delegation appeared to
/// The set of tools an agent may call.
///
/// OPT-OUT, not opt-in. Everything registered is callable unless this agent
/// disabled it by name.
///
/// This replaced two hand-maintained lists (`LEGACY_DEFAULT_TOOLS` and
/// `TOOLS_ADDED_SINCE_LAUNCH`) that existed to retroactively grant new tools to
/// old agents. Forgetting to add a tool meant it was silently absent forever —
/// no error, no log. `web_search`, `ocr`, `transcribe` and `memory` were all
/// denied that way. Opt-out removes the class: a tool works everywhere the
/// moment it is registered.
/// Tools permitted during Plan Mode (read-only inspection, recall, delegation,
/// and clarifying questions — no file writes, patches, commits, or shell mutations).
const PLAN_MODE_TOOLS: &[&str] = &[
    "read_file",
    "glob",
    "grep",
    "recall",
    "web_search",
    "web_fetch",
    "question",
    "skill",
    "playbook",
    "memory",
    "subagent",
    "todo_write",
    "git_review",
];


#[derive(Clone)]
struct LocalMessageStore {
    storage: Arc<Storage>,
    workspace: Arc<FileTree>,
}

#[async_trait]
impl MessageStore for LocalMessageStore {
    async fn get_history(
        &self,
        _user_id: &str,
        chat_id: Uuid,
        limit: Option<usize>,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<Vec<AgentMessage>> {
        let (summary, raw_messages) = self
            .storage
            .load_chat_messages(&chat_id.to_string())
            .map_err(engine_error)?;
        let mut messages = raw_messages
            .iter()
            .map(|message| chat_to_agent(&self.workspace, &summary.project_id, message))
            .collect::<Vec<_>>();
        if let Some(limit) = limit {
            messages = messages.split_off(messages.len().saturating_sub(limit));
        }
        Ok(messages)
    }

    async fn get_history_for_model(
        &self,
        user_id: &str,
        chat_id: Uuid,
        cancellation: CancellationToken,
    ) -> ajelix_agent::Result<Vec<AgentMessage>> {
        let messages = self
            .get_history(user_id, chat_id, None, cancellation)
            .await?;
        Ok(ajelix_agent::memory::reconstruct_model_history(messages))
    }

    async fn save_messages(
        &self,
        _user_id: &str,
        chat_id: Uuid,
        messages: Vec<AgentMessage>,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<()> {
        if messages.is_empty() {
            return Ok(());
        }
        let chat_id_str = chat_id.to_string();
        let project_id = self
            .storage
            .find_chat(&chat_id_str)
            .map_err(engine_error)?
            .project_id;
        let converted: Vec<ChatMessage> = messages
            .iter()
            .map(|message| agent_to_chat(&self.workspace, &project_id, message))
            .collect();
        self.storage
            .append_messages(&chat_id_str, &converted)
            .map_err(engine_error)
    }

    async fn delete_chat(
        &self,
        _user_id: &str,
        chat_id: Uuid,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<()> {
        self.storage
            .delete_chat(&chat_id.to_string())
            .map_err(engine_error)
    }
}

fn engine_error(error: crate::error::AppError) -> ajelix_agent::AgentError {
    ajelix_agent::AgentError::new(ajelix_agent::ErrorKind::Store, error.to_string())
}

/// Prefix-cache-preserving L3 archival recall + deterministic git state anchor.
///
/// Injects relevant pre-checkpoint archived snippets (`top_k = 4`) and a
/// compact deterministic git status summary **at the tail** (prepended only to
/// the newest user message), leaving `system + L1 + L2 + L0` 100% byte-identical
/// so KV prefix caching stays warm (~98-99.9% hit rate).
struct TailRecallContextProvider {
    storage: Arc<Storage>,
    workspace_root: std::path::PathBuf,
}

impl TailRecallContextProvider {
    fn new(storage: Arc<Storage>, workspace_root: std::path::PathBuf) -> Self {
        Self {
            storage,
            workspace_root,
        }
    }

    fn extract_query_terms(text: &str) -> Vec<String> {
        const STOPWORDS: &[&str] = &[
            "the", "and", "for", "that", "this", "with", "from", "have", "what", "when", "where",
            "which", "about", "into", "your", "just", "make", "need", "want", "please", "also",
            "check", "then", "there", "their", "they", "them", "been", "were", "will", "would",
            "could", "should", "dont", "does", "didnt", "cant", "wont", "here", "more", "some",
        ];
        let mut terms: Vec<String> = text
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-' && c != '.' && c != '/')
            .map(|w| w.trim_matches(|c: char| c == '.' || c == '-' || c == '/').to_ascii_lowercase())
            .filter(|w| w.len() >= 3 && !STOPWORDS.contains(&w.as_str()))
            .collect();
        terms.sort();
        terms.dedup();
        terms.truncate(16);
        terms
    }

    fn score_archived_messages(
        archived: &[ChatMessage],
        terms: &[String],
        top_k: usize,
    ) -> Vec<String> {
        if archived.is_empty() || terms.is_empty() || top_k == 0 {
            return Vec::new();
        }
        // Compute document frequency per query term for IDF weighting.
        let n_docs = archived.len().max(1) as f64;
        let mut df = vec![0usize; terms.len()];
        let lowered: Vec<String> = archived
            .iter()
            .map(|m| m.content.to_ascii_lowercase())
            .collect();
        for doc in &lowered {
            for (i, term) in terms.iter().enumerate() {
                if doc.contains(term.as_str()) {
                    df[i] += 1;
                }
            }
        }

        let mut scored: Vec<(f64, usize)> = Vec::new();
        for (idx, (msg, doc)) in archived.iter().zip(lowered.iter()).enumerate() {
            if msg.role == ajelix_agent::message::COMPACTION_WATERMARK_ROLE
                || doc.trim().is_empty()
            {
                continue;
            }
            let mut score = 0.0_f64;
            let mut matched_terms = 0usize;
            for (i, term) in terms.iter().enumerate() {
                if df[i] == 0 {
                    continue;
                }
                let tf = doc.matches(term.as_str()).count();
                if tf > 0 {
                    matched_terms += 1;
                    let idf = ((n_docs + 1.0) / (df[i] as f64 + 0.5)).ln() + 1.0;
                    let tf_norm = (tf as f64) / (tf as f64 + 1.5);
                    score += idf * tf_norm;
                }
            }
            if matched_terms == 0 {
                continue;
            }
            // Prefer messages matching multiple distinct query terms.
            score *= 1.0 + 0.35 * (matched_terms.saturating_sub(1) as f64);
            scored.push((score, idx));
        }

        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut out = Vec::new();
        for (_, idx) in scored.into_iter().take(top_k) {
            let msg = &archived[idx];
            let snippet: String = msg
                .content
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(420)
                .collect();
            if !snippet.is_empty() {
                out.push(format!("- [id={} role={}] {}", msg.id, msg.role, snippet));
            }
        }
        out
    }

    fn git_workspace_snapshot(root: &std::path::Path) -> Option<String> {
        if !root.join(".git").exists() {
            return None;
        }
        let mut cmd = std::process::Command::new("git");
        cmd.arg("-C")
            .arg(root)
            .args(["status", "--short", "--branch"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let output = cmd.output().ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim_end)
            .filter(|l| !l.is_empty())
            .take(12)
            .collect();
        if lines.is_empty() {
            return None;
        }
        Some(lines.join("\n"))
    }
}

#[async_trait]
impl ajelix_agent::memory::ContextProvider for TailRecallContextProvider {
    fn name(&self) -> &str {
        "tail_l3_recall"
    }

    fn priority(&self) -> i32 {
        100
    }

    async fn enrich(
        &self,
        mut envelope: ajelix_agent::memory::ContextEnvelope,
        context: &AgentRunContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ajelix_agent::memory::ContextEnvelope> {
        // Fast path: only run L3 archive recall once this chat has at least one
        // compaction checkpoint (otherwise 100% of history is already in L0!).
        let has_checkpoint = envelope
            .messages
            .iter()
            .any(|m| m.is_checkpoint == Some(true));
        if !has_checkpoint || context.chat_id.is_nil() {
            return Ok(envelope);
        }

        let Some(last_user_idx) = envelope.messages.iter().rposition(|m| m.role == "user") else {
            return Ok(envelope);
        };
        let user_text = envelope.messages[last_user_idx]
            .content_as_display_text()
            .unwrap_or_default();
        let terms = Self::extract_query_terms(&user_text);

        let storage = self.storage.clone();
        let chat_id = context.chat_id.to_string();
        let root = self.workspace_root.clone();
        let active_ids: std::collections::HashSet<String> = envelope
            .messages
            .iter()
            .map(|m| m.id.to_string())
            .collect();

        let (recalled, git_state) = tokio::task::spawn_blocking(move || {
            let hits = if let Ok((_, all_msgs)) = storage.load_chat_messages(&chat_id) {
                let archived: Vec<ChatMessage> = all_msgs
                    .into_iter()
                    .filter(|m| !active_ids.contains(&m.id))
                    .collect();
                Self::score_archived_messages(
                    &archived,
                    &terms,
                    ajelix_agent::defaults::memory::L3_TAIL_RECALL_TOP_K,
                )
            } else {
                Vec::new()
            };
            let git = Self::git_workspace_snapshot(&root);
            (hits, git)
        })
        .await
        .unwrap_or_else(|_| (Vec::new(), None));

        if recalled.is_empty() && git_state.is_none() {
            return Ok(envelope);
        }

        let mut preamble = String::new();
        if let Some(git) = git_state {
            preamble.push_str("[GIT WORKSPACE STATE]\n");
            preamble.push_str(&git);
            preamble.push_str("\n\n");
        }
        if !recalled.is_empty() {
            preamble.push_str("[L3 ARCHIVE RECALL — exact snippets from earlier epochs; use `recall(id=...)` for full text]\n");
            preamble.push_str(&recalled.join("\n"));
            preamble.push_str("\n\n");
        }

        // Prepend ONLY to the newest user message at the tail so the entire
        // `system + L1 + L2 + L0` prefix remains 100% byte-identical and cached!
        let target = &mut envelope.messages[last_user_idx];
        match &mut target.content {
            Some(AgentContent::Text(existing)) => {
                *existing = format!("{preamble}{existing}");
            }
            Some(AgentContent::Parts(parts)) => {
                parts.insert(0, ajelix_agent::AgentContentPart::text(preamble));
            }
            None => {
                target.content = Some(AgentContent::Text(preamble));
            }
        }

        Ok(envelope)
    }
}

#[cfg(test)]
mod tail_recall_tests {
    use super::*;

    #[test]
    fn tail_recall_scores_archived_messages_and_ignores_watermarks() {
        let archived = vec![
            ChatMessage {
                id: "m1".to_owned(),
                role: "tool".to_owned(),
                content: "driver=570.124.06 error_sig=NVRM_XID_79_FALLOFF_0x4B9A recovery=reset_pcie_slot_3".to_owned(),
                parent_message_id: None,
                created_at: String::new(),
                reasoning: None,
                metadata: None,
            },
            ChatMessage {
                id: "m2".to_owned(),
                role: "tool".to_owned(),
                content: "routine health check status=OK latency=12ms".to_owned(),
                parent_message_id: None,
                created_at: String::new(),
                reasoning: None,
                metadata: None,
            },
            ChatMessage {
                id: "wm1".to_owned(),
                role: ajelix_agent::message::COMPACTION_WATERMARK_ROLE.to_owned(),
                content: "NVRM_XID_79_FALLOFF_0x4B9A".to_owned(),
                parent_message_id: None,
                created_at: String::new(),
                reasoning: None,
                metadata: None,
            },
        ];
        let terms = TailRecallContextProvider::extract_query_terms(
            "What was the exact NVRM_XID_79_FALLOFF_0x4B9A recovery action?",
        );
        let hits = TailRecallContextProvider::score_archived_messages(&archived, &terms, 4);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].contains("id=m1"));
        assert!(hits[0].contains("reset_pcie_slot_3"));
    }

    #[tokio::test]
    async fn local_message_store_replays_persisted_watermark_while_load_chat_hides_it() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(Storage::new(dir.path().to_path_buf()).unwrap());
        let project = crate::models::Project {
            id: Uuid::new_v4().to_string(),
            name: "demo".to_owned(),
            path: dir.path().to_string_lossy().to_string(),
            created_at: Utc::now().to_rfc3339(),
            updated_at: Utc::now().to_rfc3339(),
            extra: Default::default(),
        };
        storage.save_project(&project).unwrap();
        let chat = storage.create_chat(&project.id, None).unwrap();
        let chat_id = Uuid::parse_str(&chat.id).unwrap();
        let workspace = Arc::new(FileTree::new(storage.clone()));
        let store = LocalMessageStore {
            storage: storage.clone(),
            workspace,
        };
        let cancel = CancellationToken::new();

        let u1 = AgentMessage::user("hello");
        let mut t1 = AgentMessage::new("tool", "big output ".repeat(500));
        t1.name = Some("bash".to_owned());
        let mut wm = AgentMessage::new(ajelix_agent::message::COMPACTION_WATERMARK_ROLE, "");
        wm.compaction_meta = Some(ajelix_agent::message::CompactionMeta {
            pruned_tool_ids: vec![t1.id],
            ..Default::default()
        });
        let u2 = AgentMessage::user("next");

        store
            .save_messages("u", chat_id, vec![u1, t1.clone(), wm, u2], cancel.clone())
            .await
            .unwrap();

        // Model history MUST see the persisted watermark and archive t1!
        let model_msgs = store
            .get_history_for_model("u", chat_id, cancel)
            .await
            .unwrap();
        assert_eq!(model_msgs.len(), 3);
        assert!(model_msgs[1]
            .content_as_display_text()
            .unwrap()
            .starts_with("[Archived tool output"));

        // UI history (load_chat) MUST hide the watermark row!
        let ui_chat = storage.load_chat(&chat.id).unwrap();
        assert!(ui_chat
            .messages
            .iter()
            .all(|m| m.role != ajelix_agent::message::COMPACTION_WATERMARK_ROLE));
    }
}

fn agent_to_chat(workspace: &FileTree, project_id: &str, message: &AgentMessage) -> ChatMessage {
    let content = message
        .content
        .clone()
        .map(|content| crate::image_attachments::reference_images(workspace, project_id, content));
    ChatMessage {
        id: message.id.to_string(),
        role: message.role.clone(),
        content: content
            .as_ref()
            .and_then(|content| content.display_text())
            .unwrap_or_default(),
        parent_message_id: message.parent_message_id.map(|id| id.to_string()),
        created_at: message.created_at.to_rfc3339(),
        reasoning: message.reasoning.clone(),
        metadata: serde_json::to_value(AgentMessage {
            content,
            ..message.clone()
        })
        .ok(),
    }
}

/// Only inject vLLM/SGLang-specific `chat_template_kwargs` for local or
/// private self-hosted endpoints (or when explicitly opted in via
/// `AJELIX_ENABLE_CHAT_TEMPLATE_KWARGS=1`). Strict commercial OpenAI-compatible
/// gateways (OpenAI, Anthropic, OpenRouter, LiteLLM, Azure, etc.) reject
/// unknown top-level fields with HTTP 400.
fn supports_vllm_chat_template_kwargs(base_url: &str) -> bool {
    if std::env::var("AJELIX_ENABLE_CHAT_TEMPLATE_KWARGS")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        return true;
    }
    let lower = base_url.trim().to_ascii_lowercase();
    let host = lower
        .split("://")
        .nth(1)
        .unwrap_or(&lower)
        .split('/')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("");
    matches!(host, "localhost" | "127.0.0.1" | "0.0.0.0" | "::1")
        || host.starts_with("10.")
        || host.starts_with("192.168.")
        || host.starts_with("172.")
        || host.ends_with(".local")
}

fn apply_byok_request_transform(
    mut body: serde_json::Map<String, Value>,
    context: &AgentRunContext,
) -> serde_json::Map<String, Value> {
    body = ajelix_agent::provider::apply_prompt_cache_hints(body, context);
    let disabled = context
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .is_some_and(|v| {
            v.eq_ignore_ascii_case("off")
                || v.eq_ignore_ascii_case("none")
                || v.eq_ignore_ascii_case("disable")
        });
    if disabled {
        body.remove("reasoning_effort");
    }
    body.insert(
        "chat_template_kwargs".into(),
        json!({ "enable_thinking": !disabled }),
    );
    body
}

fn chat_to_agent(workspace: &FileTree, project_id: &str, message: &ChatMessage) -> AgentMessage {
    if let Some(value) = &message.metadata {
        if let Ok(mut agent) = serde_json::from_value::<AgentMessage>(value.clone()) {
            agent.id = Uuid::parse_str(&message.id).unwrap_or(agent.id);
            agent.role = message.role.clone();
            agent.content = agent.content.map(|content| {
                crate::image_attachments::hydrate_images(workspace, project_id, content)
            });
            return agent;
        }
    }
    let mut agent = AgentMessage::new(&message.role, message.content.clone());
    agent.id = Uuid::parse_str(&message.id).unwrap_or(agent.id);
    agent.parent_message_id = message
        .parent_message_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok());
    agent.created_at = chrono::DateTime::parse_from_rfc3339(&message.created_at)
        .map(|time| time.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    agent.reasoning = message.reasoning.clone();
    agent
}

#[derive(Clone, Copy)]
enum FsKind {
    Read,
    Write,
    Edit,
    Glob,
    Grep,
    Bash,
}

/// Ask the client to approve a shell command.
///
/// Returns `None` when approved, or a refusal `ToolResult` to hand back to the
/// model. Fails CLOSED: a missing streaming bridge, a timeout, a cancelled run
/// or a malformed answer all mean "not approved" — there is no path where an
/// unanswered request becomes permission.
/// The outcome of asking the user about a shell command.
enum Approval {
    Denied(ToolResult),
    /// Approved for this one command.
    Once,
    /// Approved, and the client asked to remember the pattern.
    Always,
}
