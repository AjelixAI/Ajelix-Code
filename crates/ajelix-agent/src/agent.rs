//! Agent composition: prompt preparation, execution policies and durable runs.

use crate::agent_loop::AgentLoop;
use crate::context::{state_keys, AgentRunContext, AgentRunOptions};
use crate::defaults;
use crate::error::Result;
use crate::memory::{
    compaction_trigger_tokens_at, count_tool_schema_tokens, dedupe_system_messages,
    input_budget_tokens, preprocess_messages, trim_to_input_budget_with_schemas, BranchResolver,
    ContextCompactor, ContextEnvelope, ContextProvider, MessageStore,
};
use crate::message::AgentMessage;
use crate::middleware::AgentMiddlewarePipeline;
use crate::resilience::{NoOpResiliencePipeline, ResiliencePipeline};
use crate::response::{AgentResponse, AgentResponseUpdate, Metadata, UpdateStream};
use crate::run_collector::RunCollector;
use crate::tokenizer::Tokenizer;
use crate::tools::{ToolMetadata, ToolRegistry};
use crate::CancellationToken;
use async_trait::async_trait;
use futures::future::BoxFuture;
use futures::StreamExt;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex};
use uuid::Uuid;

pub type LoopCompleteHook = Arc<
    dyn Fn(AgentResponse, AgentRunContext, CancellationToken) -> BoxFuture<'static, ()>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub struct AgentConfig {
    pub id: Option<String>,
    pub name: String,
    pub description: Option<String>,
    pub default_model: Option<String>,
    pub system_prompt: String,
    pub allowed_tools: Option<BTreeSet<String>>,
    pub on_loop_complete: Option<LoopCompleteHook>,
}

impl AgentConfig {
    pub fn new(name: impl Into<String>, system_prompt: impl Into<String>) -> Self {
        Self {
            id: None,
            name: name.into(),
            description: None,
            default_model: None,
            system_prompt: system_prompt.into(),
            allowed_tools: None,
            on_loop_complete: None,
        }
    }
}

#[async_trait]
pub trait AgentRunner: Send + Sync {
    fn id(&self) -> &str;
    fn name(&self) -> &str;
    fn description(&self) -> Option<String>;
    fn default_model(&self) -> Option<String>;
    fn available_tools(&self) -> Vec<ToolMetadata>;

    async fn create_context(
        &self,
        user_id: &str,
        chat_id: Uuid,
        project_id: Uuid,
        options: AgentRunOptions,
    ) -> AgentRunContext;

    async fn run(
        &self,
        messages: Vec<AgentMessage>,
        context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> AgentResponse;
    fn run_streaming(
        &self,
        messages: Vec<AgentMessage>,
        context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> UpdateStream;
    async fn run_from_store(
        &self,
        user_message: AgentMessage,
        context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> AgentResponse;
    fn run_streaming_from_store(
        &self,
        user_message: AgentMessage,
        context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> UpdateStream;
}

pub struct Agent {
    id: String,
    config: AgentConfig,
    agent_loop: AgentLoop,
    message_store: Arc<dyn MessageStore>,
    branch_resolver: BranchResolver,
    context_providers: Vec<Arc<dyn ContextProvider>>,
    tool_registry: ToolRegistry,
    compactor: Option<Arc<dyn ContextCompactor>>,
    resilience: Arc<dyn ResiliencePipeline>,
    middleware: AgentMiddlewarePipeline,
    tokenizer: Tokenizer,
}

impl Agent {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: AgentConfig,
        agent_loop: AgentLoop,
        message_store: Arc<dyn MessageStore>,
        context_providers: Vec<Arc<dyn ContextProvider>>,
        tool_registry: ToolRegistry,
        compactor: Option<Arc<dyn ContextCompactor>>,
        resilience: Option<Arc<dyn ResiliencePipeline>>,
        middleware: AgentMiddlewarePipeline,
    ) -> Self {
        let id = config
            .id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().simple().to_string());
        let branch_resolver = BranchResolver::new(message_store.clone());
        Self {
            id,
            config,
            agent_loop,
            message_store,
            branch_resolver,
            context_providers,
            tool_registry,
            compactor,
            resilience: resilience.unwrap_or_else(NoOpResiliencePipeline::instance),
            middleware,
            tokenizer: Tokenizer::default(),
        }
    }

    pub fn tools(&self) -> &ToolRegistry {
        &self.tool_registry
    }
    pub fn store(&self) -> &Arc<dyn MessageStore> {
        &self.message_store
    }

    async fn prepare_messages(
        &self,
        input: Vec<AgentMessage>,
        mut context: AgentRunContext,
        cancellation: CancellationToken,
        progress_tx: Option<&mpsc::UnboundedSender<AgentResponseUpdate>>,
    ) -> Result<Vec<AgentMessage>> {
        let mut messages = input;
        if !messages.iter().any(|message| message.role == "system") {
            messages.insert(0, AgentMessage::system(&self.config.system_prompt));
        }
        if let Some(append) = context
            .state
            .string(state_keys::SYSTEM_PROMPT_APPEND)
            .filter(|value| !value.trim().is_empty())
        {
            let append = append.to_owned();
            if let Some(system) = messages.iter_mut().find(|message| message.role == "system") {
                let existing = system.text();
                system.content = Some(format!("{existing}\n\n{append}").into());
            } else {
                messages.insert(0, AgentMessage::system(append));
            }
        }

        let mut envelope = ContextEnvelope {
            messages,
            tools: self.available_tools(),
            ..ContextEnvelope::default()
        };
        let mut providers = self.context_providers.clone();
        providers.sort_by_key(|provider| provider.priority());
        for provider in providers {
            let previous = envelope.clone();
            match provider
                .enrich(previous, &context, cancellation.clone())
                .await
            {
                Ok(next) => envelope = next,
                Err(_) => { /* provider failures are non-fatal, as in the SDK */ }
            }
        }
        envelope.messages = dedupe_system_messages(&envelope.messages);

        let schemas = self
            .tool_registry
            .to_provider_tools_for_context(
                Some(&context),
                context.allowed_tools.as_ref(),
                &cancellation,
            )
            .await;
        let schema_tokens = count_tool_schema_tokens(&schemas, &self.tokenizer);
        let input_budget = input_budget_tokens(&context, schema_tokens);
        let token_count = self.tokenizer.count_messages(&envelope.messages) as u64;
        if token_count >= compaction_trigger_tokens_at(input_budget, context.auto_compaction_percent) {
            if let Some(compactor) = &self.compactor {
                if let Some(tx) = progress_tx {
                    let _ = tx.send(AgentResponseUpdate::checkpoint_phase(
                        &self.id,
                        "start",
                        "Compacting context…",
                        token_count,
                        None,
                        None,
                    ));
                }
                let mut compactable = envelope.messages.clone();
                let work = compactor.compact_if_needed(
                    &mut compactable,
                    token_count,
                    input_budget,
                    &context,
                    cancellation.clone(),
                );
                let mut did_compact = false;
                match tokio::time::timeout(
                    std::time::Duration::from_millis(defaults::memory::COMPACTION_TIMEOUT_MS),
                    work,
                )
                .await
                {
                    Ok(Ok(result)) if result.was_compacted => {
                        envelope.messages = result.compacted_messages;
                        did_compact = true;
                    }
                    _ => { /* proceed uncompacted and retry next turn */ }
                }
                if let Some(tx) = progress_tx {
                    let after_tokens = if did_compact {
                        self.tokenizer.count_messages(&envelope.messages) as u64
                    } else {
                        token_count
                    };
                    let _ = tx.send(AgentResponseUpdate::checkpoint_phase(
                        &self.id,
                        "done",
                        "Context compacted.",
                        token_count,
                        Some(after_tokens),
                        Some(did_compact),
                    ));
                }
            }
        }

        let prepared = preprocess_messages(&envelope.messages);
        Ok(trim_to_input_budget_with_schemas(
            &prepared,
            &mut context,
            &self.tokenizer,
            &schemas,
        ))
    }

    fn hook(
        &self,
        response: AgentResponse,
        context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> BoxFuture<'static, ()> {
        let hook = self.config.on_loop_complete.clone();
        Box::pin(async move {
            if let Some(hook) = hook {
                hook(response, context, cancellation).await;
            }
        })
    }
}

#[async_trait]
impl AgentRunner for Agent {
    fn id(&self) -> &str {
        &self.id
    }
    fn name(&self) -> &str {
        &self.config.name
    }
    fn description(&self) -> Option<String> {
        self.config.description.clone()
    }
    fn default_model(&self) -> Option<String> {
        self.config.default_model.clone()
    }
    fn available_tools(&self) -> Vec<ToolMetadata> {
        self.tool_registry
            .get_metadata_for_agent(self.config.allowed_tools.as_ref())
    }

    async fn create_context(
        &self,
        user_id: &str,
        chat_id: Uuid,
        project_id: Uuid,
        options: AgentRunOptions,
    ) -> AgentRunContext {
        let model = options
            .model
            .or_else(|| self.default_model())
            .unwrap_or_default();
        AgentRunContext {
            user_id: user_id.to_owned(),
            chat_id,
            project_id,
            model: model.clone(),
            web_search_enabled: options.web_search,
            temperature: options.temperature,
            top_p: options.top_p,
            max_context_tokens: options
                .max_context_tokens
                .unwrap_or_else(|| defaults::model_context_windows::resolve(Some(&model))),
            max_output_tokens: options.max_output_tokens,
            reasoning_effort: options.reasoning_effort,
            current_agent_id: Some(self.id.clone()),
            ..AgentRunContext::default()
        }
    }

    async fn run(
        &self,
        messages: Vec<AgentMessage>,
        mut context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> AgentResponse {
        if let Some(allowed) = &self.config.allowed_tools {
            context.allowed_tools = Some(allowed.clone());
        }
        let middleware_context = crate::middleware::AgentMiddlewareContext::new(
            messages,
            context.clone(),
            self.id.clone(),
        );
        let resilience = self.resilience.clone();
        let this = self.clone_for_run();
        let terminal_context = context.clone();
        let inner_cancellation = cancellation.clone();
        let result = self
            .middleware
            .execute(
                middleware_context,
                move |ctx| {
                    let resilience = resilience.clone();
                    let this = this.clone_for_run();
                    let cancellation = inner_cancellation.clone();
                    Box::pin(async move {
                        let operation: crate::resilience::ResilienceOperation =
                            Box::new(move |token: CancellationToken| {
                                let this = this.clone_for_run();
                                let ctx = ctx.clone();
                                Box::pin(async move {
                                    let prepared = this
                                        .prepare_messages(
                                            ctx.messages.clone(),
                                            ctx.run_context.clone(),
                                            token.clone(),
                                            None,
                                        )
                                        .await?;
                                    let response = this
                                        .agent_loop
                                        .execute(prepared, ctx.run_context.clone(), token.clone())
                                        .await;
                                    this.hook(response.clone(), ctx.run_context.clone(), token)
                                        .await;
                                    Ok(response)
                                })
                            });
                        resilience.execute(operation, cancellation.clone()).await
                    })
                },
                cancellation.clone(),
            )
            .await;
        match result {
            Ok(response) => response,
            Err(error) => AgentResponse::error(
                terminal_context
                    .current_agent_id
                    .unwrap_or_else(|| self.id.clone()),
                error.message,
            ),
        }
    }

    fn run_streaming(
        &self,
        messages: Vec<AgentMessage>,
        mut context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> UpdateStream {
        if let Some(allowed) = &self.config.allowed_tools {
            context.allowed_tools = Some(allowed.clone());
        }
        let this = self.clone_for_run();
        let agent_id = self.id.clone();
        Box::pin(async_stream::stream! {
            let (sender, mut receiver) = mpsc::unbounded_channel::<AgentResponseUpdate>();
            let terminal_sent = Arc::new(AtomicBool::new(false));
            let producer = {
                let this = this.clone_for_run();
                let agent_id = agent_id.clone();
                let context = context.clone();
                let sender = sender.clone();
                let cancellation = cancellation.clone();
                let inner_cancellation = cancellation.clone();
                let terminal_sent = terminal_sent.clone();
                async move {
                    let middleware_context = crate::middleware::AgentMiddlewareContext::new(messages, context.clone(), agent_id.clone());
                    let result = this.middleware.execute(middleware_context, {
                        let this = this.clone_for_run();
                        let sender = sender.clone();
                        let terminal_sent = terminal_sent.clone();
                        move |ctx| {
                            let this = this.clone_for_run();
                            let sender = sender.clone();
                            let terminal_sent = terminal_sent.clone();
                            let resilience = this.resilience.clone();
                            let cancellation = inner_cancellation.clone();
                            Box::pin(async move {
                                let operation: crate::resilience::ResilienceOperation = Box::new(move |token: CancellationToken| {
                                    let this = this.clone_for_run();
                                    let ctx = ctx.clone();
                                    let sender = sender.clone();
                                    let terminal_sent = terminal_sent.clone();
                                    Box::pin(async move {
                                        let prepared = this.prepare_messages(ctx.messages.clone(), ctx.run_context.clone(), token.clone(), Some(&sender)).await?;
                                        let mut stream = this.agent_loop.execute_streaming(prepared, ctx.run_context.clone(), token.clone());
                                        while let Some(update) = stream.next().await {
                                            if update.kind == crate::response::UpdateType::LoopComplete {
                                                terminal_sent.store(true, Ordering::Release);
                                            }
                                            if sender.send(update).is_err() { break; }
                                        }
                                        Ok(AgentResponse::empty(ctx.run_context.current_agent_id.clone().unwrap_or_else(|| this.id.clone())))
                                    })
                                });
                                resilience.execute(operation, cancellation.clone()).await
                            })
                        }
                    }, cancellation.clone()).await;
                    let mut terminal_status = "Completed";
                    let mut terminal_summary = "Completed".to_owned();
                    match result {
                        Ok(_) => {
                            this.hook(AgentResponse::empty(context.current_agent_id.clone().unwrap_or_else(|| agent_id.clone())), context.clone(), cancellation.clone()).await;
                            if cancellation.is_cancelled() {
                                terminal_status = "Cancelled";
                                terminal_summary = "Cancelled".into();
                            }
                        }
                        Err(_) if terminal_sent.load(Ordering::Acquire) => {}
                        Err(error) if error.kind == crate::ErrorKind::Cancelled => {
                            terminal_status = "Cancelled";
                            terminal_summary = "Cancelled".into();
                            let _ = sender.send(AgentResponseUpdate::cancellation(&agent_id, error.message));
                        }
                        Err(error) => {
                            terminal_status = "Error";
                            terminal_summary = error.message.clone();
                            let _ = sender.send(AgentResponseUpdate::error_update(&agent_id, error.message, Some("STREAMING_FAILED".into()), false));
                        }
                    }
                    if !terminal_sent.swap(true, Ordering::AcqRel) {
                        let metadata = Metadata::from([("status".into(), serde_json::json!(terminal_status))]);
                        let _ = sender.send(AgentResponseUpdate::loop_complete(&agent_id, Some(terminal_summary), Some(metadata)));
                    }
                    drop(sender);
                }
            };
            let producer_handle = tokio::spawn(producer);
            drop(sender);
            while let Some(update) = receiver.recv().await {
                yield update;
            }
            producer_handle.abort();
        })
    }

    async fn run_from_store(
        &self,
        mut user_message: AgentMessage,
        mut context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> AgentResponse {
        let resolution = match self
            .branch_resolver
            .resolve(
                &context.user_id,
                context.chat_id,
                user_message.parent_message_id,
                cancellation.clone(),
            )
            .await
        {
            Ok(resolution) => resolution,
            Err(error) => return AgentResponse::error(self.id.clone(), error.message),
        };
        let mut messages = resolution.messages;
        if user_message.parent_message_id.is_none() {
            user_message.parent_message_id = resolution.tip_message_id;
        }
        let parent = user_message.id;
        messages.push(user_message.clone());
        if let Err(error) = self
            .message_store
            .save_messages(
                &context.user_id,
                context.chat_id,
                vec![user_message],
                cancellation.clone(),
            )
            .await
        {
            return AgentResponse::error(self.id.clone(), error.message);
        }
        context.history_already_loaded = true;
        let response = self
            .run(messages, context.clone(), cancellation.clone())
            .await;
        let mut save = Vec::new();
        for mut message in response.messages.clone() {
            if message.parent_message_id.is_none() {
                message.parent_message_id = Some(parent);
            }
            save.push(message);
        }
        if !response.content.is_empty()
            || response
                .reasoning
                .as_ref()
                .is_some_and(|value| !value.is_empty())
        {
            let mut assistant = AgentMessage::assistant(&response.content);
            assistant.reasoning = response.reasoning.clone();
            assistant.model = (!context.model.is_empty()).then(|| context.model.clone());
            assistant.parent_message_id = Some(parent);
            save.push(assistant);
        }
        if !save.is_empty() {
            let _ = self
                .message_store
                .save_messages(
                    &context.user_id,
                    context.chat_id,
                    save,
                    CancellationToken::new(),
                )
                .await;
        }
        response
    }

    fn run_streaming_from_store(
        &self,
        mut user_message: AgentMessage,
        mut context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> UpdateStream {
        let this = self.clone_for_run();
        let agent_id = self.id.clone();
        Box::pin(async_stream::stream! {
            let resolution = match this.branch_resolver.resolve(&context.user_id, context.chat_id, user_message.parent_message_id, cancellation.clone()).await {
                Ok(resolution) => resolution,
                Err(error) => {
                    yield AgentResponseUpdate::error_update(&agent_id, error.message.clone(), error.code.clone(), false);
                    yield AgentResponseUpdate::loop_complete(&agent_id, Some(error.message), Some(Metadata::new()));
                    return;
                }
            };
            let mut messages = resolution.messages;
            if user_message.parent_message_id.is_none() { user_message.parent_message_id = resolution.tip_message_id; }
            let parent = user_message.id;
            messages.push(user_message.clone());
            if let Err(error) = this.message_store.save_messages(&context.user_id, context.chat_id, vec![user_message.clone()], cancellation.clone()).await {
                yield AgentResponseUpdate::error_update(&agent_id, error.message.clone(), error.code.clone(), false);
                yield AgentResponseUpdate::loop_complete(&agent_id, Some(error.message), Some(Metadata::new()));
                return;
            }
            context.history_already_loaded = true;
            let collector = Arc::new(Mutex::new(RunCollector::new(agent_id.clone(), context.model.clone())));
            let guard = PersistenceGuard::new(this.message_store.clone(), context.user_id.clone(), context.chat_id, parent, collector.clone());
            let mut stream = this.run_streaming(messages, context.clone(), cancellation.clone());
            while let Some(update) = stream.next().await {
                let is_turn_complete = update.kind == crate::response::UpdateType::TurnComplete;
                let completed_turn = {
                    let mut locked = collector.lock().await;
                    locked.apply(&update);
                    if is_turn_complete {
                        locked.drain_completed(parent)
                    } else {
                        Vec::new()
                    }
                };
                if !completed_turn.is_empty() {
                    if this
                        .message_store
                        .save_messages(
                            &context.user_id,
                            context.chat_id,
                            completed_turn.clone(),
                            CancellationToken::new(),
                        )
                        .await
                        .is_err()
                    {
                        // Keep unsaved turns in the collector so PersistenceGuard retries on finish.
                        collector.lock().await.restore_unsaved(completed_turn);
                    }
                }
                yield update;
            }
            drop(stream);
            if let Err(error) = guard.finish().await {
                yield AgentResponseUpdate::error_update(
                    &agent_id,
                    format!("The response could not be saved: {}", error.message),
                    error.code.clone(),
                    false,
                );
            }
        })
    }
}

// Cloning the agent shares its providers/stores, not run-local state.
impl Agent {
    fn clone_for_run(&self) -> RunAgent {
        RunAgent {
            id: self.id.clone(),
            config: self.config.clone(),
            agent_loop: self.agent_loop.clone(),
            message_store: self.message_store.clone(),
            branch_resolver: BranchResolver::new(self.message_store.clone()),
            context_providers: self.context_providers.clone(),
            tool_registry: self.tool_registry.clone(),
            compactor: self.compactor.clone(),
            resilience: self.resilience.clone(),
            middleware: self.middleware.clone(),
            tokenizer: Tokenizer::default(),
        }
    }
}

type RunAgent = Agent;

struct PersistenceGuard {
    store: Arc<dyn MessageStore>,
    user_id: String,
    chat_id: Uuid,
    parent: Uuid,
    collector: Arc<Mutex<RunCollector>>,
    finished: bool,
}

impl PersistenceGuard {
    fn new(
        store: Arc<dyn MessageStore>,
        user_id: String,
        chat_id: Uuid,
        parent: Uuid,
        collector: Arc<Mutex<RunCollector>>,
    ) -> Self {
        Self {
            store,
            user_id,
            chat_id,
            parent,
            collector,
            finished: false,
        }
    }

    async fn finish(mut self) -> Result<()> {
        let collector = self.collector.lock().await.clone();
        let messages = collector.into_messages(self.parent);
        if !messages.is_empty() {
            self.finished = true;
            self.store
                .save_messages(
                    &self.user_id,
                    self.chat_id,
                    messages,
                    CancellationToken::new(),
                )
                .await?;
        }
        self.finished = true;
        Ok(())
    }
}

impl Drop for PersistenceGuard {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let Ok(collector) = self.collector.try_lock().map(|guard| guard.clone()) else {
            return;
        };
        let messages = collector.into_messages(self.parent);
        if messages.is_empty() {
            return;
        }
        let store = self.store.clone();
        let user_id = self.user_id.clone();
        let chat_id = self.chat_id;
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let _ = store
                    .save_messages(&user_id, chat_id, messages, CancellationToken::new())
                    .await;
            });
        }
    }
}
