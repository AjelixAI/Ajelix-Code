//! Desktop engine host: authenticated provider, local tools and run dispatch.

use crate::auth::{Account, AuthManager};
use crate::commands::approval_notification;
use crate::error::{error, Result};
use crate::mcp::McpService;
use crate::models::{AgentDefinition, ChatMessage, ChatSummary, McpManifest, Settings, TodoItem};
use crate::products::ProductStore;
use crate::storage::Storage;
use crate::tools::LocalTools;
use crate::workspace::Workspace;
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
use ajelix_agent::steering::SteeringInbox;
use ajelix_agent::tools::{
    execute_proxy_tool, AgentTool, DynamicDescriptionTool, EmitSseEvent, ToolExecutionContext,
    ToolExecutor, ToolRegistry, ToolRequestRegistry, ToolResult,
};
use ajelix_agent::CancellationToken;
use async_trait::async_trait;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::sync::Mutex;
use uuid::Uuid;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachedFile {
    pub name: Option<String>,
    pub path: String,
    pub media_type: Option<String>,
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
    pub files: Vec<AttachedFile>,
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

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalResolveRequest {
    pub request_id: String,
    pub granted: bool,
}

struct RunControl {
    cancellation: Mutex<CancellationToken>,
    steering: Arc<SteeringInbox>,
}

#[derive(Clone)]
struct RunHandle {
    run_id: String,
    control: Arc<RunControl>,
}

#[derive(Clone)]
pub struct EngineHost {
    storage: Arc<Storage>,
    products: ProductStore,
    workspace: Arc<Workspace>,
    mcp: McpService,
    auth: Arc<AuthManager>,
    approvals: crate::approvals::ApprovalBroker,
    requests: ToolRequestRegistry,
    runs: Arc<Mutex<HashMap<String, RunHandle>>>,
}

impl EngineHost {
    pub fn new(
        storage: Arc<Storage>,
        products: ProductStore,
        workspace: Arc<Workspace>,
        approvals: crate::approvals::ApprovalBroker,
        mcp: McpService,
        auth: Arc<AuthManager>,
    ) -> Self {
        Self {
            storage,
            products,
            workspace,
            mcp,
            auth,
            approvals,
            requests: ToolRequestRegistry::new(),
            runs: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub async fn send_message(
        &self,
        app: &AppHandle,
        request: SendMessageRequest,
    ) -> Result<SendMessageAccepted> {
        if request.content.trim().is_empty() {
            return Err(error("message content cannot be empty"));
        }
        if let Some(handle) = self.runs.lock().await.get(&request.chat_id).cloned() {
            let cancelling = handle.control.cancellation.lock().await.is_cancelled();
            if !cancelling {
                return Err(error("this chat already has a running task"));
            }
            self.wait_for_run_removal(&request.chat_id).await?;
        }
        let chat = self.storage.find_chat(&request.chat_id)?;
        let settings = self.storage.load_settings()?;
        let model = self.resolve_model(request.model.clone(), &settings).await?;
        let provider_settings = self.auth.provider_settings(&model).await?;
        let account = self.auth.status().await?.account.unwrap_or(Account {
            subject: "local-user".into(),
            email: None,
            name: None,
            org: None,
            tenant_id: None,
        });
        let run_id = Uuid::new_v4().to_string();
        let cancellation = CancellationToken::new();
        let control = Arc::new(RunControl {
            cancellation: Mutex::new(cancellation.clone()),
            steering: Arc::new(SteeringInbox::new()),
        });
        // Run registration happens only after every attachment is admitted.
        let parent = request
            .parent_message_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok());
        let mut user = AgentMessage::user(request.content.trim());
        user.parent_message_id = parent;
        user.version = request.version;
        if !request.files.is_empty() {
            let mut parts = vec![AgentContentPart::text(request.content.trim())];
            let mut image_count = 0_usize;
            let mut aggregate_bytes = 0_usize;
            for file in &request.files {
                let bytes = self.workspace.read_bytes(&chat.project_id, &file.path)?;
                let media_type = crate::image_attachments::normalize_media_type(
                    file.media_type
                        .as_deref()
                        .or(file.content_type.as_deref())
                        .unwrap_or("application/octet-stream"),
                );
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
                    let stored = crate::image_attachments::store_image(
                        &self.workspace,
                        &chat.project_id,
                        &media_type,
                        &bytes,
                    )?;
                    parts.push(AgentContentPart::image_url(stored.url, None));
                } else {
                    let text = String::from_utf8_lossy(&bytes);
                    parts.push(AgentContentPart::text(format!(
                        "File: {}\n```\n{}\n```",
                        file.path, text
                    )));
                }
            }
            user.content = Some(AgentContent::Parts(parts));
        }
        self.runs.lock().await.insert(
            chat.id.clone(),
            RunHandle {
                run_id: run_id.clone(),
                control: control.clone(),
            },
        );
        let agent_definition = self.resolve_agent(request.agent_id, &chat, &settings)?;
        let host = self.clone();
        let app = app.clone();
        let chat_id = chat.id.clone();
        let run_id_for_task = run_id.clone();
        tokio::spawn(async move {
            host.execute_run(
                app,
                run_id_for_task,
                chat,
                user,
                agent_definition,
                model,
                provider_settings,
                account,
                control,
            )
            .await;
        });
        Ok(SendMessageAccepted { run_id, chat_id })
    }

    pub async fn cancel_run(&self, chat_id: &str) -> Result<()> {
        let handle = self
            .runs
            .lock()
            .await
            .get(chat_id)
            .cloned()
            .ok_or_else(|| error("no running task for this chat"))?;
        handle.control.steering.clear().await;
        handle.control.cancellation.lock().await.cancel();
        self.wait_for_run_removal(chat_id).await
    }

    pub async fn steer_run(&self, app: &AppHandle, chat_id: &str, content: &str) -> Result<()> {
        let text = content.trim();
        if text.is_empty() {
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
        let chat = self.storage.find_chat(chat_id)?;
        let user = AgentMessage::user(text);
        let mut row = agent_to_chat(&self.workspace, &chat.project_id, &user);
        if let Some(metadata) = row.metadata.as_mut() {
            metadata["steered"] = Value::Bool(true);
        }
        self.storage.append_message(chat_id, &row)?;
        emit_run_event(
            app,
            &self.storage,
            &handle.run_id,
            chat_id,
            "user_message".into(),
            serde_json::to_value(&row)?,
        )
        .await;
        handle.control.steering.push(user).await;
        Ok(())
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
        let models = self.auth.models_list().await?;
        models
            .into_iter()
            .next()
            .map(|model| model.id)
            .ok_or_else(|| error("no models are available for this account"))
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
                    mcp_ids: Vec::new(),
                    playbook_ids: Vec::new(),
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
            mcp_ids: Vec::new(),
            playbook_ids: Vec::new(),
            created_at: String::new(),
            updated_at: String::new(),
            extra: Default::default(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_run(
        self,
        app: AppHandle,
        run_id: String,
        chat: ChatSummary,
        first_message: AgentMessage,
        definition: AgentDefinition,
        model: String,
        provider_settings: crate::auth::ProviderSettings,
        account: Account,
        control: Arc<RunControl>,
    ) {
        let project_id = Uuid::parse_str(&chat.project_id).unwrap_or_else(|_| Uuid::new_v4());
        let chat_id = Uuid::parse_str(&chat.id).unwrap_or_else(|_| Uuid::new_v4());
        let root = match self.workspace.project_root(&chat.project_id) {
            Ok(root) => root,
            Err(error) => {
                emit_error(&app, &self.storage, &run_id, &chat.id, error.to_string()).await;
                self.finish_run(&run_id, &chat.id).await;
                return;
            }
        };
        let store = Arc::new(LocalMessageStore {
            storage: self.storage.clone(),
            workspace: self.workspace.clone(),
        });
        let registry = ToolRegistry::new();
        let local_tools = Arc::new(LocalTools::new(
            self.workspace.clone(),
            self.approvals.clone(),
            Arc::new({
                let app = app.clone();
                move |request| approval_notification(&app, &request)
            }),
        ));
        for kind in [
            FsKind::Read,
            FsKind::Write,
            FsKind::Edit,
            FsKind::Glob,
            FsKind::Grep,
            FsKind::Bash,
        ] {
            registry.register(Arc::new(FsTool {
                kind,
                tools: local_tools.clone(),
                project_id: chat.project_id.clone(),
            }));
        }
        registry.register(Arc::new(RecallTool::new(self.storage.clone())));
        registry.register(Arc::new(SkillTool {
            products: self.products.clone(),
            allowed: definition.skill_ids.clone(),
        }));
        registry.register(Arc::new(PlaybookTool {
            products: self.products.clone(),
            allowed: definition.playbook_ids.clone(),
        }));
        registry.register(Arc::new(TodoTool {
            workspace: self.workspace.clone(),
            project_id: chat.project_id.clone(),
            chat_id: chat.id.clone(),
        }));
        registry.register(Arc::new(QuestionTool));
        if let Err(error) = self.register_mcp_tools(&registry, &definition).await {
            emit_error(&app, &self.storage, &run_id, &chat.id, error.to_string()).await;
            self.finish_run(&run_id, &chat.id).await;
            return;
        }
        let mut headers = std::collections::HashMap::new();
        if let Some(tenant) = provider_settings.tenant_id {
            headers.insert("X-Ajelix-Tenant-Id".into(), tenant);
        }
        let config = ProviderConfig {
            base_url: provider_settings.base_url,
            api_key: provider_settings.access_token,
            default_model: model.clone(),
            vision_model: model.clone(),
            custom_headers: headers,
            supports_reasoning: true,
            ..ProviderConfig::default()
        };
        let provider = Arc::new(OpenAiCompatibleProvider::new(
            config.clone(),
            registry.clone(),
        ));
        let executor = Arc::new(ToolExecutor::new(registry.clone()));
        let agent_loop = AgentLoop::new(provider.clone(), registry.clone(), executor);
        let compactor = Arc::new(SummarizingContextCompactor::new(store.clone()));
        let resilience = Arc::new(pipeline_with_circuit(ProviderCircuitBreakerRegistry::new(
            ResilienceOptions::default(),
        )));
        let prompt = build_system_prompt(&root, &definition);
        let agent = Agent::new(
            AgentConfig {
                id: Some(definition.id.clone()),
                name: definition.name.clone(),
                description: Some(definition.description.clone()),
                default_model: Some(model.clone()),
                system_prompt: prompt,
                allowed_tools: None,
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
        let base_context = AgentRunContext {
            user_id: account.subject,
            org_id: account.org.unwrap_or_default(),
            chat_id,
            project_id,
            model,
            current_agent_id: Some(definition.id),
            steering: Some(control.steering.clone()),
            ..AgentRunContext::default()
        };
        let mut message = first_message;
        loop {
            let (context, _request_registry) = self.run_context(
                app.clone(),
                run_id.clone(),
                chat.id.clone(),
                base_context.clone(),
            );
            let cancellation = control.cancellation.lock().await.clone();
            let updates = agent.run_streaming_from_store(message, context, cancellation);
            forward_updates(
                &app,
                &self.storage,
                &run_id,
                &chat.id,
                updates,
                &definition.name,
            )
            .await;
            // A steer claimed by the agent loop never reaches this fallback. If
            // it arrived after the final step, continue in a follow-up turn but
            // keep the same run and event subscription alive.
            let pending = control.steering.claim().await;
            let Some(next) = pending.into_iter().next() else {
                break;
            };
            message = next;
        }
        self.finish_run(&run_id, &chat.id).await;
        let _ = app.emit("run-done", json!({"runId": run_id, "chatId": chat.id}));
    }

    fn run_context(
        &self,
        app: AppHandle,
        run_id: String,
        chat_id: String,
        mut context: AgentRunContext,
    ) -> (AgentRunContext, ToolRequestRegistry) {
        let registry = self.requests.clone();
        context
            .state
            .set_arc("ToolRequestRegistry", Arc::new(registry.clone()));
        let emit: EmitSseEvent = Arc::new(move |event, data| {
            let app = app.clone();
            let run_id = run_id.clone();
            let chat_id = chat_id.clone();
            Box::pin(async move {
                let data = if data.is_string() {
                    data.as_str().unwrap_or_default().to_owned()
                } else {
                    serde_json::to_string(&data).unwrap_or_else(|_| "{}".into())
                };
                let _ = app.emit(
                    "run-event",
                    RunEvent {
                        run_id,
                        chat_id,
                        event,
                        data,
                    },
                );
                Ok(())
            })
        });
        context.state.set_arc("EmitSSEEvent", Arc::new(emit));
        (context, registry)
    }

    async fn register_mcp_tools(
        &self,
        registry: &ToolRegistry,
        definition: &AgentDefinition,
    ) -> Result<()> {
        let selected = if definition.mcp_ids.is_empty() {
            self.products.mcp()?
        } else {
            self.products
                .mcp()?
                .into_iter()
                .filter(|server| definition.mcp_ids.contains(&server.id))
                .collect()
        };
        for manifest in selected {
            let discovered = self.mcp.test(&manifest).await.map_err(|e| {
                error(format!(
                    "MCP server '{}' could not be connected: {e}",
                    manifest.name
                ))
            })?;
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

    async fn wait_for_run_removal(&self, chat_id: &str) -> Result<()> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if !self.runs.lock().await.contains_key(chat_id) {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(error("the previous run is still stopping; try again"));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn finish_run(&self, run_id: &str, chat_id: &str) {
        self.runs.lock().await.remove(chat_id);
        let _ = run_id;
    }
}

fn pipeline_with_circuit(registry: ProviderCircuitBreakerRegistry) -> DefaultResiliencePipeline {
    use ajelix_agent::resilience::ResiliencePipelineBuilder;
    ResiliencePipelineBuilder::new()
        .with_circuit_breaker("default", registry)
        .build()
}

fn build_system_prompt(root: &std::path::Path, definition: &AgentDefinition) -> String {
    let mut prompt = format!(
        "You are Ajelix, a local agentic software engineering assistant.\n\
Workspace root: {}. All file and shell tools operate in this folder.\n\
Inspect before editing. Make targeted changes with the available tools. Run relevant checks and report real evidence; never claim success without it. Keep answers concise. Use the user's language. Do not require a plan, deployment, or project manifest for ordinary conversation.\n",
        root.display()
    );
    if !definition.instructions.trim().is_empty() {
        prompt.push_str("\nAgent-specific instructions:\n");
        prompt.push_str(&definition.instructions);
    }
    prompt
}

fn sanitize_tool_name(name: &str) -> String {
    let value: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if value.is_empty() {
        "mcp".into()
    } else {
        value
    }
}

#[derive(Clone)]
struct LocalMessageStore {
    storage: Arc<Storage>,
    workspace: Arc<Workspace>,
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
        let history = self
            .storage
            .load_chat(&chat_id.to_string())
            .map_err(engine_error)?;
        let mut messages = history
            .messages
            .iter()
            .map(|message| chat_to_agent(&self.workspace, &history.summary.project_id, message))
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
        let mut messages = self
            .get_history(user_id, chat_id, None, cancellation)
            .await?;
        if let Some(index) = messages
            .iter()
            .rposition(|message| message.is_checkpoint == Some(true))
        {
            messages = messages.split_off(index);
        }
        Ok(messages)
    }

    async fn save_messages(
        &self,
        _user_id: &str,
        chat_id: Uuid,
        messages: Vec<AgentMessage>,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<()> {
        let project_id = self
            .storage
            .find_chat(&chat_id.to_string())
            .map_err(engine_error)?
            .project_id;
        for message in messages {
            self.storage
                .append_message(
                    &chat_id.to_string(),
                    &agent_to_chat(&self.workspace, &project_id, &message),
                )
                .map_err(engine_error)?;
        }
        Ok(())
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

fn agent_to_chat(workspace: &Workspace, project_id: &str, message: &AgentMessage) -> ChatMessage {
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

fn chat_to_agent(workspace: &Workspace, project_id: &str, message: &ChatMessage) -> AgentMessage {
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

struct FsTool {
    kind: FsKind,
    tools: Arc<LocalTools>,
    project_id: String,
}

#[async_trait]
impl AgentTool for FsTool {
    fn name(&self) -> &str {
        match self.kind {
            FsKind::Read => "read_file",
            FsKind::Write => "write_file",
            FsKind::Edit => "edit_file",
            FsKind::Glob => "glob",
            FsKind::Grep => "grep",
            FsKind::Bash => "bash",
        }
    }
    fn description(&self) -> &str {
        match self.kind {
            FsKind::Read => "Read a UTF-8 text file from the local workspace.",
            FsKind::Write => "Create or replace a UTF-8 text file in the workspace after approval.",
            FsKind::Edit => "Replace one exact text occurrence in a workspace file after approval.",
            FsKind::Glob => "Find workspace files by name substring.",
            FsKind::Grep => "Search workspace text files for a case-insensitive substring.",
            FsKind::Bash => {
                "Run a shell command in the workspace after approval and return real stdout/stderr."
            }
        }
    }
    fn parameters_schema(&self) -> Value {
        match self.kind {
            FsKind::Read => {
                json!({"type":"object","properties":{"path":{"type":"string","description":"Workspace-relative path"},"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1}},"required":["path"]})
            }
            FsKind::Write => {
                json!({"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"]})
            }
            FsKind::Edit => {
                json!({"type":"object","properties":{"path":{"type":"string"},"oldText":{"type":"string"},"newText":{"type":"string"}},"required":["path","oldText","newText"]})
            }
            FsKind::Glob | FsKind::Grep => {
                json!({"type":"object","properties":{"query":{"type":"string"},"limit":{"type":"integer","minimum":1}},"required":["query"]})
            }
            FsKind::Bash => {
                json!({"type":"object","properties":{"command":{"type":"string"},"timeout_seconds":{"type":"integer","minimum":1,"maximum":600}},"required":["command"]})
            }
        }
    }
    fn is_destructive(&self) -> bool {
        matches!(self.kind, FsKind::Write | FsKind::Edit | FsKind::Bash)
    }
    fn requires_confirmation(&self) -> bool {
        self.is_destructive()
    }
    fn timeout(&self) -> Option<Duration> {
        Some(Duration::from_secs(if matches!(self.kind, FsKind::Bash) {
            600
        } else {
            60
        }))
    }

    async fn execute(
        &self,
        arguments: Value,
        context: ToolExecutionContext,
        cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let result = match self.kind {
            FsKind::Read => {
                let path = required_string(&arguments, "path")?;
                self.tools
                    .read(&self.project_id, path)
                    .await
                    .map(ToolResult::success)
            }
            FsKind::Write => {
                let path = required_string(&arguments, "path")?;
                let content = required_string(&arguments, "content")?;
                self.tools
                    .write(
                        &context.chat_id.to_string(),
                        &self.project_id,
                        path,
                        content,
                        Some(&cancellation),
                    )
                    .await
                    .map(|_| {
                        ToolResult::file_operation(format!("Wrote {path}"), vec![path.into()], None)
                    })
            }
            FsKind::Edit => {
                let path = required_string(&arguments, "path")?;
                let old = arguments
                    .get("oldText")
                    .or_else(|| arguments.get("old_text"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let new = arguments
                    .get("newText")
                    .or_else(|| arguments.get("new_text"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                self.tools
                    .edit(
                        &context.chat_id.to_string(),
                        &self.project_id,
                        path,
                        old,
                        new,
                        Some(&cancellation),
                    )
                    .await
                    .map(|_| {
                        ToolResult::file_operation(
                            format!("Edited {path}"),
                            vec![path.into()],
                            Some(vec![path.into()]),
                        )
                    })
            }
            FsKind::Glob | FsKind::Grep => {
                let query = required_string(&arguments, "query")?;
                let limit = arguments
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map(|value| value as usize);
                self.tools
                    .search(&self.project_id, query, limit)
                    .await
                    .map(|matches| {
                        let output = if matches.is_empty() {
                            "No matches found.".into()
                        } else {
                            matches
                                .into_iter()
                                .map(|m| {
                                    format!("{}:{}:{}: {}", m.path, m.line_number, m.column, m.line)
                                })
                                .collect::<Vec<_>>()
                                .join("\n")
                        };
                        ToolResult::success(output)
                    })
            }
            FsKind::Bash => {
                let command = required_string(&arguments, "command")?;
                let seconds = arguments
                    .get("timeout_seconds")
                    .and_then(Value::as_u64)
                    .unwrap_or(120)
                    .clamp(1, 600);
                self.tools
                    .bash(
                        &context.chat_id.to_string(),
                        &self.project_id,
                        command,
                        Duration::from_secs(seconds),
                        Some(cancellation),
                    )
                    .await
                    .map(|output| {
                        let text = format!(
                            "exit_code: {}\nstdout:\n{}\nstderr:\n{}",
                            output
                                .exit_code
                                .map(|c| c.to_string())
                                .unwrap_or_else(|| "unknown".into()),
                            output.stdout,
                            output.stderr
                        );
                        if output.success {
                            ToolResult::success(text)
                        } else {
                            ToolResult::error(text, "COMMAND_FAILED")
                        }
                    })
            }
        };
        result.map_err(|error| {
            ajelix_agent::AgentError::new(ajelix_agent::ErrorKind::Tool, error.to_string())
        })
    }
}

/// Retrieves exact archived observations by durable message id. Compaction
/// changes only the active prompt; the JSONL history remains complete.
pub struct RecallTool {
    storage: Arc<Storage>,
}

impl RecallTool {
    pub fn new(storage: Arc<Storage>) -> Self {
        Self { storage }
    }

    async fn history(&self, chat_id: Uuid) -> ajelix_agent::Result<crate::models::ChatHistory> {
        let storage = self.storage.clone();
        let chat_id = chat_id.to_string();
        tokio::task::spawn_blocking(move || storage.load_chat(&chat_id))
            .await
            .map_err(|error| {
                ajelix_agent::AgentError::new(ajelix_agent::ErrorKind::Store, error.to_string())
            })?
            .map_err(engine_error)
    }
}

#[async_trait]
impl AgentTool for RecallTool {
    fn name(&self) -> &str {
        "recall"
    }

    fn description(&self) -> &str {
        "Retrieve archived conversation content after compaction. Use id for exact retrieval or query to find message ids and snippets. Scoped to the current chat."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "id": {"type": "string", "description": "Message id from an archived-output citation"},
                "query": {"type": "string", "description": "Text to find in archived messages"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 10, "description": "Maximum search results; default 5"}
            }
        })
    }

    fn timeout(&self) -> Option<Duration> {
        Some(Duration::from_secs(15))
    }

    async fn validate_arguments(
        &self,
        arguments: &Value,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<bool> {
        Ok(["id", "query"].iter().any(|key| {
            arguments
                .get(*key)
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty())
        }))
    }

    async fn execute(
        &self,
        arguments: Value,
        context: ToolExecutionContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let id = arguments
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let query = arguments
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty());

        if let Some(id_text) = id {
            let Ok(id) = Uuid::parse_str(id_text) else {
                return Ok(ToolResult::error(
                    "id must be a valid message GUID.",
                    "RECALL_INVALID_ID",
                ));
            };
            let id_text = id.to_string();
            let content = self
                .history(context.chat_id)
                .await?
                .messages
                .into_iter()
                .find(|message| message.id == id_text)
                .map(|message| message.content);
            return Ok(match content {
                Some(content) => ToolResult::success(content),
                None => ToolResult::error(
                    format!("No archived message with id {id} exists in this chat."),
                    "RECALL_NOT_FOUND",
                ),
            });
        }

        let Some(query) = query else {
            return Ok(ToolResult::error(
                "Provide either id (exact retrieval) or query (search archived messages).",
                "RECALL_MISSING_ARGUMENT",
            ));
        };
        let limit = arguments
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(5)
            .clamp(1, 10) as usize;
        let history = self.history(context.chat_id).await?;
        let mut matches = history
            .messages
            .into_iter()
            .filter(|message| !chat_message_is_checkpoint(message))
            .filter(|message| message.content.contains(query))
            .collect::<Vec<_>>();
        matches.sort_by(|left, right| right.created_at.cmp(&left.created_at));
        if matches.is_empty() {
            return Ok(ToolResult::success(format!(
                "No archived messages in this chat contain {}.",
                serde_json::to_string(query).unwrap_or_else(|_| format!("\"{query}\""))
            )));
        }
        let results = matches
            .into_iter()
            .take(limit)
            .map(|message| {
                format!(
                    "id={} role={} tool={}\n{}",
                    message.id,
                    message.role,
                    chat_message_tool_name(&message),
                    truncate_chars(&message.content, 500)
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        Ok(ToolResult::success(format!(
            "{results}\n\nCall recall with id=<guid> to retrieve the complete original content."
        )))
    }
}

fn chat_message_is_checkpoint(message: &ChatMessage) -> bool {
    message.metadata.as_ref().is_some_and(|metadata| {
        ["IsCheckpoint", "isCheckpoint", "is_checkpoint"]
            .iter()
            .any(|key| metadata.get(*key).and_then(Value::as_bool).unwrap_or(false))
    })
}

fn chat_message_tool_name(message: &ChatMessage) -> String {
    message
        .metadata
        .as_ref()
        .and_then(|metadata| {
            ["Name", "name"].iter().find_map(|key| {
                metadata
                    .get(*key)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
        })
        .unwrap_or_else(|| "-".into())
}

fn truncate_chars(value: &str, maximum: usize) -> String {
    let mut chars = value.chars();
    let mut output = chars.by_ref().take(maximum).collect::<String>();
    if chars.next().is_some() {
        output.push('…');
    }
    output
}

fn required_string<'a>(arguments: &'a Value, key: &str) -> ajelix_agent::Result<&'a str> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            ajelix_agent::AgentError::new(
                ajelix_agent::ErrorKind::InvalidInput,
                format!("missing required string argument: {key}"),
            )
        })
}

struct SkillTool {
    products: ProductStore,
    allowed: Vec<String>,
}

#[async_trait]
impl AgentTool for SkillTool {
    fn name(&self) -> &str {
        "skill"
    }
    fn description(&self) -> &str {
        "Load instructions from a locally installed skill by name."
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","properties":{"name":{"type":"string","description":"Skill name"}},"required":["name"]})
    }
    async fn dynamic_description(
        &self,
        _context: Option<&AgentRunContext>,
        _cancellation: CancellationToken,
    ) -> Option<String> {
        let skills = self
            .products
            .skills()
            .ok()?
            .into_iter()
            .filter(|skill| {
                skill.enabled && (self.allowed.is_empty() || self.allowed.contains(&skill.id))
            })
            .collect::<Vec<_>>();
        let list = if skills.is_empty() {
            "No local skills installed.".into()
        } else {
            skills
                .into_iter()
                .map(|skill| format!("- {}: {}", skill.name, skill.description))
                .collect::<Vec<_>>()
                .join("\n")
        };
        Some(format!(
            "Load a local skill's full instructions before using it. Available skills:\n{list}"
        ))
    }
    async fn execute(
        &self,
        arguments: Value,
        _context: ToolExecutionContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let name = required_string(&arguments, "name")?;
        let skill = self
            .products
            .skills()
            .map_err(engine_error)?
            .into_iter()
            .find(|skill| {
                skill.enabled
                    && skill.name.eq_ignore_ascii_case(name)
                    && (self.allowed.is_empty() || self.allowed.contains(&skill.id))
            })
            .ok_or_else(|| {
                ajelix_agent::AgentError::new(
                    ajelix_agent::ErrorKind::ToolNotFound,
                    format!("skill not found: {name}"),
                )
            })?;
        Ok(ToolResult::success(format!(
            "# {}\n\n{}",
            skill.name, skill.content
        )))
    }
}

#[async_trait]
impl DynamicDescriptionTool for SkillTool {
    async fn get_dynamic_description(
        &self,
        context: Option<&AgentRunContext>,
        cancellation: CancellationToken,
    ) -> String {
        self.dynamic_description(context, cancellation)
            .await
            .unwrap_or_else(|| self.description().into())
    }
}

struct PlaybookTool {
    products: ProductStore,
    allowed: Vec<String>,
}

#[async_trait]
impl AgentTool for PlaybookTool {
    fn name(&self) -> &str {
        "playbook"
    }
    fn description(&self) -> &str {
        "Load a local engineering playbook by name and follow its steps."
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","properties":{"name":{"type":"string"}},"required":["name"]})
    }
    async fn execute(
        &self,
        arguments: Value,
        _context: ToolExecutionContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let name = required_string(&arguments, "name")?;
        let playbook = self
            .products
            .playbooks()
            .map_err(engine_error)?
            .into_iter()
            .find(|playbook| {
                playbook.name.eq_ignore_ascii_case(name)
                    && (self.allowed.is_empty() || self.allowed.contains(&playbook.id))
            })
            .ok_or_else(|| {
                ajelix_agent::AgentError::new(
                    ajelix_agent::ErrorKind::ToolNotFound,
                    format!("playbook not found: {name}"),
                )
            })?;
        Ok(ToolResult::success(format!(
            "# {}\n\n{}",
            playbook.name, playbook.content
        )))
    }
}

struct TodoTool {
    workspace: Arc<Workspace>,
    project_id: String,
    chat_id: String,
}

#[async_trait]
impl AgentTool for TodoTool {
    fn name(&self) -> &str {
        "todo_write"
    }
    fn description(&self) -> &str {
        "Replace the task list for this chat with concrete pending, in-progress, and completed work items."
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","properties":{"todos":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"content":{"type":"string"},"status":{"type":"string","enum":["pending","in_progress","completed"]},"activeForm":{"type":"string"}},"required":["id","content","status"]}}},"required":["todos"]})
    }
    async fn execute(
        &self,
        arguments: Value,
        context: ToolExecutionContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let todos: Vec<TodoItem> =
            serde_json::from_value(arguments.get("todos").cloned().unwrap_or_else(|| json!([])))?;
        let path = self
            .workspace
            .resolve(
                &self.project_id,
                &format!(".ajelix/tasks/{}.json", self.chat_id),
            )
            .map_err(engine_error)?;
        Storage::write_json(&path, &todos).map_err(engine_error)?;
        if let Some(emit) = context
            .run_context
            .state
            .get::<EmitSseEvent>("EmitSSEEvent")
            .cloned()
        {
            emit("todo_updated".into(), serde_json::to_value(&todos)?).await?;
        }
        Ok(ToolResult::success(format!(
            "Updated {} task(s).",
            todos.len()
        )))
    }
}

struct QuestionTool;

#[async_trait]
impl AgentTool for QuestionTool {
    fn name(&self) -> &str {
        "question"
    }
    fn description(&self) -> &str {
        "Ask the user one or more structured questions when their answer changes the implementation. Do not ask for information already available locally."
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","properties":{"questions":{"type":"array","items":{"type":"object","properties":{"question":{"type":"string"},"header":{"type":"string"},"options":{"type":"array","items":{"type":"object","properties":{"label":{"type":"string"},"description":{"type":"string"}}}},"multiple":{"type":"boolean"}},"required":["question","options"]}}},"required":["questions"]})
    }
    fn is_proxy(&self) -> bool {
        true
    }
    fn timeout(&self) -> Option<Duration> {
        Some(Duration::from_secs(300))
    }
    async fn execute(
        &self,
        arguments: Value,
        context: ToolExecutionContext,
        cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        Ok(execute_proxy_tool(
            self.name(),
            arguments,
            &context,
            Duration::from_secs(300),
            cancellation,
        )
        .await)
    }
}

struct McpTool {
    service: McpService,
    manifest: McpManifest,
    remote_name: String,
    display_name: String,
    description: String,
    schema: Value,
    destructive: bool,
}

#[async_trait]
impl AgentTool for McpTool {
    fn name(&self) -> &str {
        &self.display_name
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters_schema(&self) -> Value {
        self.schema.clone()
    }
    fn is_destructive(&self) -> bool {
        self.destructive
    }
    fn timeout(&self) -> Option<Duration> {
        Some(Duration::from_secs(60))
    }
    async fn execute(
        &self,
        arguments: Value,
        _context: ToolExecutionContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        let result = self
            .service
            .call_tool(&self.manifest, &self.remote_name, arguments)
            .await
            .map_err(engine_error)?;
        let text = mcp_result_text(&result);
        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if is_error {
            Ok(ToolResult::error(text, "MCP_ERROR"))
        } else {
            Ok(ToolResult::success(text))
        }
    }
}

fn mcp_result_text(result: &Value) -> String {
    if let Some(parts) = result.get("content").and_then(Value::as_array) {
        let text = parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n");
        if !text.is_empty() {
            return text;
        }
    }
    result
        .get("structuredContent")
        .cloned()
        .unwrap_or_else(|| result.clone())
        .to_string()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RunEvent {
    run_id: String,
    chat_id: String,
    event: String,
    data: String,
}

async fn emit_error(
    app: &AppHandle,
    storage: &Storage,
    run_id: &str,
    chat_id: &str,
    message: String,
) {
    let data = serde_json::to_string(&json!({"message": message})).unwrap_or_else(|_| "{}".into());
    let _ = storage.append_update(
        chat_id,
        json!({"runId": run_id, "event": "error", "data": data}),
    );
    let _ = app.emit(
        "run-event",
        RunEvent {
            run_id: run_id.into(),
            chat_id: chat_id.into(),
            event: "error".into(),
            data,
        },
    );
    let _ = app.emit("run-done", json!({"runId": run_id, "chatId": chat_id}));
}

async fn forward_updates(
    app: &AppHandle,
    storage: &Storage,
    run_id: &str,
    chat_id: &str,
    mut updates: ajelix_agent::response::UpdateStream,
    agent_name: &str,
) {
    use futures_util::StreamExt;
    let mut buffered: Option<(String, String)> = None;
    loop {
        let incoming = if buffered.is_some() {
            match tokio::time::timeout(Duration::from_millis(80), updates.next()).await {
                Ok(update) => update,
                Err(_) => {
                    flush_stream_buffer(app, storage, run_id, chat_id, &mut buffered).await;
                    continue;
                }
            }
        } else {
            updates.next().await
        };
        let Some(update) = incoming else { break };
        match update.kind {
            UpdateType::Content | UpdateType::Reasoning => {
                let channel = if update.kind == UpdateType::Content {
                    "content"
                } else {
                    "reasoning"
                }
                .to_owned();
                let text = if channel == "content" {
                    update.content.clone().unwrap_or_default()
                } else {
                    update.reasoning.clone().unwrap_or_default()
                };
                match &mut buffered {
                    Some((current, acc)) if *current == channel => acc.push_str(&text),
                    _ => {
                        flush_stream_buffer(app, storage, run_id, chat_id, &mut buffered).await;
                        buffered = Some((channel, text));
                    }
                }
            }
            _ => {
                flush_stream_buffer(app, storage, run_id, chat_id, &mut buffered).await;
                let (event, data) = map_update(update, agent_name);
                emit_run_event(app, storage, run_id, chat_id, event, data).await;
            }
        }
    }
    flush_stream_buffer(app, storage, run_id, chat_id, &mut buffered).await;
}

async fn flush_stream_buffer(
    app: &AppHandle,
    storage: &Storage,
    run_id: &str,
    chat_id: &str,
    buffered: &mut Option<(String, String)>,
) {
    let Some((channel, text)) = buffered.take() else {
        return;
    };
    if text.is_empty() {
        return;
    }
    let key = if channel == "content" {
        "content"
    } else {
        "reasoning"
    };
    emit_run_event(app, storage, run_id, chat_id, channel, json!({key: text})).await;
}

async fn emit_run_event(
    app: &AppHandle,
    storage: &Storage,
    run_id: &str,
    chat_id: &str,
    event: String,
    data: Value,
) {
    let data = serde_json::to_string(&data).unwrap_or_else(|_| "{}".into());
    let _ = storage.append_update(
        chat_id,
        json!({"runId": run_id, "event": event, "data": data}),
    );
    let _ = app.emit(
        "run-event",
        RunEvent {
            run_id: run_id.into(),
            chat_id: chat_id.into(),
            event,
            data,
        },
    );
}

fn metadata_to_json(metadata: &ajelix_agent::response::Metadata) -> Value {
    serde_json::to_value(metadata).unwrap_or_else(|_| json!({}))
}

fn map_update(update: AgentResponseUpdate, agent_name: &str) -> (String, Value) {
    let metadata = update.metadata.clone().unwrap_or_default();
    match update.kind {
        UpdateType::MessageStart => {
            let mut data = metadata;
            data.insert("agentName".into(), json!(agent_name));
            ("message_start".into(), metadata_to_json(&data))
        }
        UpdateType::ToolCallDelta => {
            let delta = update.tool_call_delta.unwrap_or_else(|| {
                ajelix_agent::response::ToolCallDeltaUpdate {
                    index: 0,
                    tool_name: None,
                    arguments_delta: String::new(),
                    arguments_so_far: String::new(),
                }
            });
            (
                "tool_call_delta".into(),
                json!({"tool": delta.tool_name, "index": delta.index, "argumentsDelta": delta.arguments_delta, "argumentsSoFar": delta.arguments_so_far}),
            )
        }
        UpdateType::ToolCallStart => {
            let call = update.tool_call.unwrap_or_default();
            (
                "tool_start".into(),
                json!({"toolCallId": call.tool_call_id, "tool": call.tool_name}),
            )
        }
        UpdateType::ToolCallsStart => ("tool_calls_start".into(), metadata_to_json(&metadata)),
        UpdateType::ToolCallExecuting => {
            let call = update.tool_call.unwrap_or_default();
            (
                "tool_executing".into(),
                json!({"toolCallId": call.tool_call_id, "tool": call.tool_name, "arguments": call.arguments}),
            )
        }
        UpdateType::ToolCallComplete => {
            let call = update.tool_call.unwrap_or_default();
            (
                "tool_complete".into(),
                json!({"toolCallId": call.tool_call_id, "tool": call.tool_name, "result": call.result, "isError": call.is_error}),
            )
        }
        UpdateType::ToolCallsEnd => ("tool_calls_end".into(), metadata_to_json(&metadata)),
        UpdateType::TurnComplete => ("turn_complete".into(), metadata_to_json(&metadata)),
        UpdateType::MessageComplete => {
            ("message_complete".into(), json!({"agentName": agent_name}))
        }
        UpdateType::LoopComplete => ("loop_complete".into(), metadata_to_json(&metadata)),
        UpdateType::Checkpoint => (
            "checkpoint".into(),
            json!({"content": update.content, "metadata": metadata}),
        ),
        UpdateType::Error => {
            let error = update.error.unwrap_or(ajelix_agent::response::ErrorUpdate {
                message: "Agent error".into(),
                code: None,
                is_recoverable: false,
                recovery_suggestion: None,
            });
            (
                "error".into(),
                json!({"message": error.message, "code": error.code, "recoverable": error.is_recoverable}),
            )
        }
        UpdateType::Cancellation => ("cancelled".into(), json!({"message": update.content})),
        UpdateType::AgentHandoff => (
            "agent_handoff".into(),
            json!({"agentId": update.agent_id, "content": update.content, "metadata": metadata}),
        ),
        UpdateType::BudgetExceeded => (
            "error".into(),
            json!({"message": update.content.unwrap_or_else(|| "Budget exceeded".into()), "code": "BUDGET_EXCEEDED"}),
        ),
        UpdateType::RetryingAfterError => ("retrying".into(), metadata_to_json(&metadata)),
        UpdateType::StreamReset => ("stream_reset".into(), json!({"reason": update.content})),
        UpdateType::Content | UpdateType::Reasoning => {
            unreachable!("stream deltas are coalesced separately")
        }
    }
}
