//! Multi-agent orchestration and case-insensitive agent resolution.

use crate::agent::AgentRunner;
use crate::context::{AgentRunContext, StateBag};
use crate::defaults;
use crate::error::{AgentError, ErrorKind, Result};
use crate::message::AgentMessage;
use crate::observer::{LlmCallObserver, LlmCallRecord};
use crate::provider::AIProvider;
use crate::response::{AgentResponse, AgentResponseUpdate, Metadata, UpdateStream, UpdateType};
use crate::CancellationToken;
use async_stream::stream;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::{stream, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, RwLock};
use uuid::Uuid;

const LAST_ROUTED_AGENT: &str = "LastRoutedAgent";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrchestrationType {
    Single,
    Sequential,
    Parallel,
    Router,
    Debate,
    Workflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParallelMergeStrategy {
    Concatenate,
    FirstWins,
    VoteMajority,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrchestratorOptions {
    pub orchestration_type: OrchestrationType,
    pub agent_names: Vec<String>,
    pub router_agent_name: Option<String>,
    pub judge_agent_name: Option<String>,
    pub max_iterations: usize,
    pub max_concurrency: usize,
    pub debate_rounds: usize,
    pub merge_strategy: ParallelMergeStrategy,
    pub pass_full_history_on_handoff: bool,
}

impl Default for OrchestratorOptions {
    fn default() -> Self {
        Self {
            orchestration_type: OrchestrationType::Single,
            agent_names: Vec::new(),
            router_agent_name: None,
            judge_agent_name: None,
            max_iterations: defaults::agent_loop::MAX_DEPTH,
            max_concurrency: 5,
            debate_rounds: 3,
            merge_strategy: ParallelMergeStrategy::Concatenate,
            pass_full_history_on_handoff: true,
        }
    }
}

/// A declarative agent-to-agent transition, retained for workflow hosts.
#[derive(Clone)]
pub struct AgentTransition {
    pub from_agent_id: String,
    pub to_agent_id: String,
    pub condition: Option<String>,
    pub context_passthrough: Option<StateBag>,
    pub timestamp: DateTime<Utc>,
}

impl AgentTransition {
    pub fn new(from_agent_id: impl Into<String>, to_agent_id: impl Into<String>) -> Self {
        Self {
            from_agent_id: from_agent_id.into(),
            to_agent_id: to_agent_id.into(),
            condition: None,
            context_passthrough: None,
            timestamp: Utc::now(),
        }
    }
}

impl fmt::Debug for AgentTransition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentTransition")
            .field("from_agent_id", &self.from_agent_id)
            .field("to_agent_id", &self.to_agent_id)
            .field("condition", &self.condition)
            .field("context_passthrough", &self.context_passthrough)
            .field("timestamp", &self.timestamp)
            .finish()
    }
}

/// Thread-safe registry whose names deduplicate without ASCII case sensitivity.
/// The first spelling is retained, as with the SDK's HashSet.
#[derive(Clone, Default)]
pub struct AgentNameRegistry {
    names: Arc<RwLock<BTreeMap<String, String>>>,
}

impl fmt::Debug for AgentNameRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentNameRegistry")
            .field("names", &self.get_all())
            .finish()
    }
}

impl AgentNameRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, name: impl Into<String>) {
        let name = name.into();
        self.names
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(name.to_lowercase())
            .or_insert(name);
    }

    pub fn get_all(&self) -> Vec<String> {
        self.names
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .cloned()
            .collect()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.names
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains_key(&name.to_lowercase())
    }

    pub fn len(&self) -> usize {
        self.names
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Resolves shared [`AgentRunner`] instances by case-insensitive registration
/// name. Rust runners are already assembled, so no DI/tool-stamping shim is
/// needed; their `available_tools` metadata remains the single source of truth.
#[derive(Clone, Default)]
pub struct AgentFactory {
    agents: Arc<RwLock<BTreeMap<String, Arc<dyn AgentRunner>>>>,
    registry: AgentNameRegistry,
    router_provider: Option<Arc<dyn AIProvider>>,
}

impl fmt::Debug for AgentFactory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentFactory")
            .field("available_agents", &self.get_available_agents())
            .field("has_router_provider", &self.router_provider.is_some())
            .finish()
    }
}

impl AgentFactory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_router_provider(router_provider: Arc<dyn AIProvider>) -> Self {
        Self {
            router_provider: Some(router_provider),
            ..Self::default()
        }
    }

    pub fn registry(&self) -> &AgentNameRegistry {
        &self.registry
    }

    pub fn register(&self, name: impl Into<String>, agent: Arc<dyn AgentRunner>) {
        let name = name.into();
        self.registry.register(name.clone());
        self.agents
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(name.to_lowercase(), agent);
    }

    pub fn create_agent(&self, agent_name: &str) -> Result<Arc<dyn AgentRunner>> {
        self.try_get_agent(agent_name).ok_or_else(|| {
            AgentError::new(
                ErrorKind::Orchestration,
                format!(
                    "Agent '{agent_name}' is not registered. Available agents: {}",
                    self.get_available_agents().join(", ")
                ),
            )
        })
    }

    pub fn try_get_agent(&self, name: &str) -> Option<Arc<dyn AgentRunner>> {
        self.agents
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&name.to_lowercase())
            .cloned()
    }

    pub fn get_available_agents(&self) -> Vec<String> {
        self.registry.get_all()
    }

    pub fn create_orchestrator(
        &self,
        options: OrchestratorOptions,
    ) -> Result<Arc<dyn Orchestrator>> {
        let orchestrator: Arc<dyn Orchestrator> = match options.orchestration_type {
            OrchestrationType::Sequential => {
                Arc::new(SequentialOrchestrator::new(self.clone(), options))
            }
            OrchestrationType::Parallel => {
                Arc::new(ParallelOrchestrator::new(self.clone(), options))
            }
            OrchestrationType::Router => {
                let provider = self.router_provider.clone().ok_or_else(|| {
                    AgentError::new(
                        ErrorKind::Orchestration,
                        "No AI provider configured for routing",
                    )
                })?;
                Arc::new(RouterOrchestrator::new(self.clone(), provider, options))
            }
            OrchestrationType::Debate => Arc::new(DebateOrchestrator::new(self.clone(), options)),
            OrchestrationType::Workflow => {
                Arc::new(IterativeOrchestrator::new(self.clone(), options))
            }
            OrchestrationType::Single => {
                return Err(AgentError::new(
                    ErrorKind::Orchestration,
                    "Orchestration type 'single' is not supported",
                ));
            }
        };
        Ok(orchestrator)
    }
}

#[async_trait]
pub trait Orchestrator: Send + Sync {
    fn id(&self) -> &str;
    fn name(&self) -> &str;
    fn orchestration_type(&self) -> OrchestrationType;
    fn agents(&self) -> Result<Vec<Arc<dyn AgentRunner>>>;

    async fn execute(
        &self,
        messages: Vec<AgentMessage>,
        context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> AgentResponse;

    fn execute_streaming(
        &self,
        messages: Vec<AgentMessage>,
        context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> UpdateStream;
}

#[derive(Debug, Clone, Copy, Default)]
struct Usage {
    cost: f64,
    prompt_tokens: u64,
    completion_tokens: u64,
    cached_tokens: u64,
    observed: bool,
}

impl Usage {
    fn from_response(response: &AgentResponse) -> Self {
        Self {
            cost: response.cost,
            prompt_tokens: response.prompt_tokens,
            completion_tokens: response.completion_tokens,
            cached_tokens: 0,
            observed: false,
        }
    }

    fn observe_update(&mut self, update: &AgentResponseUpdate) {
        if self.observed || update.kind != UpdateType::LoopComplete {
            return;
        }
        let Some(metadata) = update.metadata.as_ref() else {
            return;
        };
        self.cost = metadata_f64(metadata, "totalCost").unwrap_or(0.0);
        self.prompt_tokens = metadata_u64(metadata, "totalPromptTokens").unwrap_or(0);
        self.completion_tokens = metadata_u64(metadata, "totalCompletionTokens").unwrap_or(0);
        self.cached_tokens = metadata_u64(metadata, "totalCachedTokens").unwrap_or(0);
    }

    fn add_to(self, context: &mut AgentRunContext) {
        context.total_cost += self.cost;
        context.total_prompt_tokens += self.prompt_tokens;
        context.total_completion_tokens += self.completion_tokens;
        context.total_cached_tokens += self.cached_tokens;
    }
}

fn metadata_f64(metadata: &Metadata, key: &str) -> Option<f64> {
    metadata.get(key)?.as_f64()
}

fn metadata_u64(metadata: &Metadata, key: &str) -> Option<u64> {
    metadata.get(key)?.as_u64()
}

/// Preserves an existing observer while recovering the reference-semantics
/// accounting that the C# orchestrators obtain from a child context.
struct AccountingObserver {
    usage: Arc<Mutex<Usage>>,
    next: Option<Arc<dyn LlmCallObserver>>,
}

#[async_trait]
impl LlmCallObserver for AccountingObserver {
    async fn on_llm_call(&self, record: LlmCallRecord, cancellation: CancellationToken) {
        {
            let mut usage = self
                .usage
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            usage.observed = true;
            usage.cost += record
                .explicit_cost_usd
                .or(record.provider_reported_cost_usd)
                .unwrap_or(0.0);
            usage.prompt_tokens += record.prompt_tokens.unwrap_or(0);
            usage.completion_tokens += record.completion_tokens.unwrap_or(0);
            usage.cached_tokens += record.cached_read_tokens.unwrap_or(0);
        }
        if let Some(next) = &self.next {
            next.on_llm_call(record, cancellation).await;
        }
    }
}

fn child_context(parent: &AgentRunContext, agent_id: &str) -> (AgentRunContext, Arc<Mutex<Usage>>) {
    let mut child = parent.clone_for_agent(agent_id.to_owned());
    let usage = Arc::new(Mutex::new(Usage::default()));
    child.llm_observer = Some(Arc::new(AccountingObserver {
        usage: Arc::clone(&usage),
        next: child.llm_observer.clone(),
    }));
    (child, usage)
}

fn observed_usage(usage: &Arc<Mutex<Usage>>) -> Option<Usage> {
    let usage = *usage
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    usage.observed.then_some(usage)
}

fn finish_usage(
    parent: &mut AgentRunContext,
    observed: &Arc<Mutex<Usage>>,
    streamed: Usage,
    response: Option<&AgentResponse>,
) {
    if let Some(usage) = observed_usage(observed) {
        usage.add_to(parent);
    } else if let Some(response) = response {
        Usage::from_response(response).add_to(parent);
    } else {
        streamed.add_to(parent);
    }
}

fn orchestrator_id(context: &AgentRunContext, fallback: &str) -> String {
    context
        .current_agent_id
        .clone()
        .unwrap_or_else(|| fallback.to_owned())
}

fn cancelled_response(context: &AgentRunContext, fallback: &str) -> AgentResponse {
    AgentResponse::error(orchestrator_id(context, fallback), "operation cancelled")
}

fn failure_response(
    context: &AgentRunContext,
    fallback: &str,
    error: impl Into<String>,
) -> AgentResponse {
    AgentResponse::error(orchestrator_id(context, fallback), error)
}

fn with_parent_usage(mut response: AgentResponse, context: &AgentRunContext) -> AgentResponse {
    response.cost = context.total_cost;
    response.prompt_tokens = context.total_prompt_tokens;
    response.completion_tokens = context.total_completion_tokens;
    response
}

fn handoff(agent_id: &str, content: String, metadata: Option<Metadata>) -> AgentResponseUpdate {
    AgentResponseUpdate {
        agent_id: agent_id.to_owned(),
        kind: UpdateType::AgentHandoff,
        content: Some(content),
        reasoning: None,
        tool_call: None,
        tool_call_delta: None,
        error: None,
        continuation_token: None,
        metadata,
    }
}

fn new_id() -> String {
    Uuid::new_v4().simple().to_string()
}

pub struct SequentialOrchestrator {
    id: String,
    factory: AgentFactory,
    options: OrchestratorOptions,
}

impl SequentialOrchestrator {
    pub fn new(factory: AgentFactory, options: OrchestratorOptions) -> Self {
        Self {
            id: new_id(),
            factory,
            options,
        }
    }

    pub fn options(&self) -> &OrchestratorOptions {
        &self.options
    }
}

#[async_trait]
impl Orchestrator for SequentialOrchestrator {
    fn id(&self) -> &str {
        &self.id
    }
    fn name(&self) -> &str {
        "Sequential"
    }
    fn orchestration_type(&self) -> OrchestrationType {
        OrchestrationType::Sequential
    }

    fn agents(&self) -> Result<Vec<Arc<dyn AgentRunner>>> {
        self.options
            .agent_names
            .iter()
            .map(|name| self.factory.create_agent(name))
            .collect()
    }

    async fn execute(
        &self,
        messages: Vec<AgentMessage>,
        mut context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> AgentResponse {
        let mut current_messages = messages;
        let mut last_response = None;
        for agent_name in &self.options.agent_names {
            if cancellation.is_cancelled() {
                return cancelled_response(&context, &self.id);
            }
            let agent = match self.factory.create_agent(agent_name) {
                Ok(agent) => agent,
                Err(error) => return failure_response(&context, &self.id, error.message),
            };
            let agent_id = agent.id().to_owned();
            let (agent_context, usage) = child_context(&context, &agent_id);
            let response = agent
                .run(
                    current_messages.clone(),
                    agent_context,
                    cancellation.clone(),
                )
                .await;
            finish_usage(&mut context, &usage, Usage::default(), Some(&response));
            if self.options.pass_full_history_on_handoff {
                current_messages.push(AgentMessage::assistant(response.content.clone()));
            } else {
                current_messages = vec![AgentMessage::user(response.content.clone())];
            }
            context.completed_agent_ids.push(agent_id);
            last_response = Some(response);
        }
        match last_response {
            Some(response) => with_parent_usage(response, &context),
            None => failure_response(&context, "orchestrator", "No agents configured"),
        }
    }

    fn execute_streaming(
        &self,
        messages: Vec<AgentMessage>,
        mut context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> UpdateStream {
        let id = self.id.clone();
        let factory = self.factory.clone();
        let options = self.options.clone();
        Box::pin(stream! {
            let mut current_messages = messages;
            for agent_name in &options.agent_names {
                if cancellation.is_cancelled() {
                    yield AgentResponseUpdate::cancellation(&id, "operation cancelled");
                    yield AgentResponseUpdate::loop_complete(&id, Some("Cancelled".to_owned()), None);
                    return;
                }
                let agent = match factory.create_agent(agent_name) {
                    Ok(agent) => agent,
                    Err(error) => {
                        yield AgentResponseUpdate::error_update(&id, error.message, error.code, error.recoverable);
                        yield AgentResponseUpdate::loop_complete(&id, Some("Orchestration failed".to_owned()), None);
                        return;
                    }
                };
                let agent_id = agent.id().to_owned();
                let (agent_context, usage) = child_context(&context, &agent_id);
                yield handoff(&agent_id, format!("Handing off to {agent_name}"), None);
                let mut content = String::new();
                let mut streamed_usage = Usage::default();
                let mut updates = agent.run_streaming(current_messages.clone(), agent_context, cancellation.clone());
                while let Some(update) = updates.next().await {
                    if update.kind == UpdateType::Content {
                        if let Some(text) = update.content.as_deref() { content.push_str(text); }
                    }
                    streamed_usage.observe_update(&update);
                    yield update;
                }
                finish_usage(&mut context, &usage, streamed_usage, None);
                if options.pass_full_history_on_handoff {
                    current_messages.push(AgentMessage::assistant(content));
                } else {
                    current_messages = vec![AgentMessage::user(content)];
                }
                context.completed_agent_ids.push(agent_id);
            }
        })
    }
}

#[derive(Clone)]
pub struct ParallelOrchestrator {
    id: String,
    factory: AgentFactory,
    options: OrchestratorOptions,
}

impl ParallelOrchestrator {
    pub fn new(factory: AgentFactory, options: OrchestratorOptions) -> Self {
        Self {
            id: new_id(),
            factory,
            options,
        }
    }

    pub fn options(&self) -> &OrchestratorOptions {
        &self.options
    }

    fn majority_vote(results: &[AgentResponse]) -> String {
        let mut groups: BTreeMap<String, (String, usize, usize)> = BTreeMap::new();
        for (index, response) in results.iter().enumerate() {
            let trimmed = response.content.trim().to_owned();
            let key = trimmed.to_lowercase();
            groups
                .entry(key)
                .and_modify(|group| group.1 += 1)
                .or_insert((trimmed, 1, index));
        }
        groups
            .into_values()
            .max_by(|left, right| left.1.cmp(&right.1).then_with(|| right.2.cmp(&left.2)))
            .map(|group| group.0)
            .unwrap_or_default()
    }
}

#[async_trait]
impl Orchestrator for ParallelOrchestrator {
    fn id(&self) -> &str {
        &self.id
    }
    fn name(&self) -> &str {
        "Parallel"
    }
    fn orchestration_type(&self) -> OrchestrationType {
        OrchestrationType::Parallel
    }

    fn agents(&self) -> Result<Vec<Arc<dyn AgentRunner>>> {
        self.options
            .agent_names
            .iter()
            .map(|name| self.factory.create_agent(name))
            .collect()
    }

    async fn execute(
        &self,
        messages: Vec<AgentMessage>,
        mut context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> AgentResponse {
        if self.options.max_concurrency == 0 {
            return failure_response(
                &context,
                "orchestrator",
                "MaxConcurrency must be greater than zero",
            );
        }
        let base_context = context.clone();
        let factory = self.factory.clone();
        let results: Vec<(AgentResponse, Option<Usage>)> =
            stream::iter(self.options.agent_names.iter().cloned())
                .map(|agent_name| {
                    let messages = messages.clone();
                    let base_context = base_context.clone();
                    let cancellation = cancellation.clone();
                    let factory = factory.clone();
                    async move {
                        if cancellation.is_cancelled() {
                            return (cancelled_response(&base_context, "orchestrator"), None);
                        }
                        let agent = match factory.create_agent(&agent_name) {
                            Ok(agent) => agent,
                            Err(error) => {
                                return (
                                    failure_response(&base_context, "orchestrator", error.message),
                                    None,
                                )
                            }
                        };
                        let (agent_context, usage) = child_context(&base_context, agent.id());
                        let response = agent.run(messages, agent_context, cancellation).await;
                        (response, observed_usage(&usage))
                    }
                })
                .buffered(self.options.max_concurrency)
                .collect()
                .await;

        let responses: Vec<_> = results
            .iter()
            .map(|(response, _)| response.clone())
            .collect();
        let valid: Vec<_> = responses
            .iter()
            .filter(|response| !response.is_error())
            .cloned()
            .collect();
        if valid.is_empty() {
            return failure_response(&context, "orchestrator", "All parallel agents failed");
        }

        for (response, observed) in &results {
            if let Some(usage) = observed {
                usage.add_to(&mut context);
            } else {
                Usage::from_response(response).add_to(&mut context);
            }
        }
        let content = match self.options.merge_strategy {
            ParallelMergeStrategy::FirstWins => valid[0].content.clone(),
            ParallelMergeStrategy::VoteMajority => Self::majority_vote(&valid),
            ParallelMergeStrategy::Concatenate => valid
                .iter()
                .map(|response| response.content.as_str())
                .collect::<Vec<_>>()
                .join("\n\n---\n\n"),
        };
        AgentResponse {
            agent_id: orchestrator_id(&context, "orchestrator"),
            content,
            reasoning: None,
            messages: Vec::new(),
            tool_executions: Vec::new(),
            cost: context.total_cost,
            prompt_tokens: context.total_prompt_tokens,
            completion_tokens: context.total_completion_tokens,
            is_complete: true,
            continuation_token: None,
            error_message: None,
        }
    }

    fn execute_streaming(
        &self,
        messages: Vec<AgentMessage>,
        context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> UpdateStream {
        let this = self.clone();
        Box::pin(stream! {
            let response = this.execute(messages, context, cancellation).await;
            yield AgentResponseUpdate::message_start(&response.agent_id, None);
            yield AgentResponseUpdate::content_update(&response.agent_id, response.content);
            yield AgentResponseUpdate::loop_complete(&response.agent_id, Some("Parallel execution complete".to_owned()), None);
        })
    }
}

pub struct IterativeOrchestrator {
    id: String,
    factory: AgentFactory,
    options: OrchestratorOptions,
}

impl IterativeOrchestrator {
    pub fn new(factory: AgentFactory, options: OrchestratorOptions) -> Self {
        Self {
            id: new_id(),
            factory,
            options,
        }
    }

    pub fn options(&self) -> &OrchestratorOptions {
        &self.options
    }

    fn max_iterations(&self) -> usize {
        self.options.max_iterations
    }
}

fn is_converged(content: &str) -> bool {
    let uppercase = content.to_uppercase();
    uppercase.contains("[DONE]") || uppercase.contains("[COMPLETE]")
}

fn continuation_message(iteration: usize, max_iterations: usize) -> AgentMessage {
    AgentMessage::user(format!(
        "Continue from where you left off. This is iteration {} of {max_iterations}. If you are done, include [COMPLETE] in your response.",
        iteration + 2
    ))
}

#[async_trait]
impl Orchestrator for IterativeOrchestrator {
    fn id(&self) -> &str {
        &self.id
    }
    fn name(&self) -> &str {
        "Iterative"
    }
    fn orchestration_type(&self) -> OrchestrationType {
        OrchestrationType::Workflow
    }

    fn agents(&self) -> Result<Vec<Arc<dyn AgentRunner>>> {
        self.options
            .agent_names
            .iter()
            .take(1)
            .map(|name| self.factory.create_agent(name))
            .collect()
    }

    async fn execute(
        &self,
        messages: Vec<AgentMessage>,
        mut context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> AgentResponse {
        let Some(agent_name) = self.options.agent_names.first() else {
            return failure_response(
                &context,
                &self.id,
                "No agent configured for iterative execution",
            );
        };
        let agent = match self.factory.create_agent(agent_name) {
            Ok(agent) => agent,
            Err(error) => return failure_response(&context, &self.id, error.message),
        };
        let max_iterations = self.max_iterations();
        let mut current_messages = messages;
        let mut last_response = None;
        for iteration in 0..max_iterations {
            if cancellation.is_cancelled() {
                return cancelled_response(&context, &self.id);
            }
            let (agent_context, usage) = child_context(&context, agent.id());
            let response = agent
                .run(
                    current_messages.clone(),
                    agent_context,
                    cancellation.clone(),
                )
                .await;
            finish_usage(&mut context, &usage, Usage::default(), Some(&response));
            let converged = is_converged(&response.content);
            if !converged {
                current_messages.push(AgentMessage::assistant(response.content.clone()));
                current_messages.push(continuation_message(iteration, max_iterations));
            }
            last_response = Some(response);
            if converged {
                break;
            }
        }
        match last_response {
            Some(response) => with_parent_usage(response, &context),
            None => failure_response(&context, "orchestrator", "No iterations completed"),
        }
    }

    fn execute_streaming(
        &self,
        messages: Vec<AgentMessage>,
        mut context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> UpdateStream {
        let id = self.id.clone();
        let factory = self.factory.clone();
        let options = self.options.clone();
        Box::pin(stream! {
            let Some(agent_name) = options.agent_names.first() else {
                yield AgentResponseUpdate::error_update(&id, "No agent configured for iterative execution", None, false);
                yield AgentResponseUpdate::loop_complete(&id, Some("Orchestration failed".to_owned()), None);
                return;
            };
            let agent = match factory.create_agent(agent_name) {
                Ok(agent) => agent,
                Err(error) => {
                    yield AgentResponseUpdate::error_update(&id, error.message, error.code, error.recoverable);
                    yield AgentResponseUpdate::loop_complete(&id, Some("Orchestration failed".to_owned()), None);
                    return;
                }
            };
            let max_iterations = options.max_iterations;
            let mut current_messages = messages;
            for iteration in 0..max_iterations {
                if cancellation.is_cancelled() {
                    yield AgentResponseUpdate::cancellation(&id, "operation cancelled");
                    yield AgentResponseUpdate::loop_complete(&id, Some("Cancelled".to_owned()), None);
                    return;
                }
                let (agent_context, usage) = child_context(&context, agent.id());
                let metadata = BTreeMap::from([("iteration".to_owned(), serde_json::json!(iteration + 1))]);
                yield handoff(agent.id(), format!("Iteration {}/{}", iteration + 1, max_iterations), Some(metadata));
                let mut content = String::new();
                let mut streamed_usage = Usage::default();
                let mut updates = agent.run_streaming(current_messages.clone(), agent_context, cancellation.clone());
                while let Some(update) = updates.next().await {
                    if update.kind == UpdateType::Content {
                        if let Some(text) = update.content.as_deref() { content.push_str(text); }
                    }
                    streamed_usage.observe_update(&update);
                    yield update;
                }
                finish_usage(&mut context, &usage, streamed_usage, None);
                if is_converged(&content) { break; }
                current_messages.push(AgentMessage::assistant(content));
                current_messages.push(continuation_message(iteration, max_iterations));
            }
        })
    }
}

#[derive(Clone)]
pub struct DebateOrchestrator {
    id: String,
    factory: AgentFactory,
    options: OrchestratorOptions,
}

impl DebateOrchestrator {
    pub fn new(factory: AgentFactory, options: OrchestratorOptions) -> Self {
        Self {
            id: new_id(),
            factory,
            options,
        }
    }

    pub fn options(&self) -> &OrchestratorOptions {
        &self.options
    }
}

#[async_trait]
impl Orchestrator for DebateOrchestrator {
    fn id(&self) -> &str {
        &self.id
    }
    fn name(&self) -> &str {
        "Debate"
    }
    fn orchestration_type(&self) -> OrchestrationType {
        OrchestrationType::Debate
    }

    fn agents(&self) -> Result<Vec<Arc<dyn AgentRunner>>> {
        self.options
            .agent_names
            .iter()
            .map(|name| self.factory.create_agent(name))
            .collect()
    }

    async fn execute(
        &self,
        messages: Vec<AgentMessage>,
        mut context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> AgentResponse {
        if self.options.agent_names.len() < 2 {
            return AgentResponse::error(&self.id, "Debate requires at least 2 agents");
        }
        let mut transcript = messages;
        let original_query = transcript
            .iter()
            .rev()
            .find(|message| message.role == "user")
            .map(AgentMessage::text)
            .unwrap_or_default();

        for round in 0..self.options.debate_rounds {
            for agent_name in &self.options.agent_names {
                if cancellation.is_cancelled() {
                    return cancelled_response(&context, &self.id);
                }
                let agent = match self.factory.create_agent(agent_name) {
                    Ok(agent) => agent,
                    Err(error) => return failure_response(&context, &self.id, error.message),
                };
                let (agent_context, usage) = child_context(&context, agent.id());
                let round_prompt = if round == 0 {
                    original_query.clone()
                } else {
                    format!(
                        "Based on the discussion so far, provide your perspective. This is round {} of {}.",
                        round + 1,
                        self.options.debate_rounds
                    )
                };
                let mut round_messages = transcript.clone();
                round_messages.push(AgentMessage::user(format!(
                    "[{agent_name} - Round {}] {round_prompt}",
                    round + 1
                )));
                let response = agent
                    .run(round_messages, agent_context, cancellation.clone())
                    .await;
                finish_usage(&mut context, &usage, Usage::default(), Some(&response));
                transcript.push(AgentMessage::assistant(format!(
                    "[{agent_name}]: {}",
                    response.content
                )));
            }
        }

        if let Some(judge_name) = self
            .options
            .judge_agent_name
            .as_deref()
            .filter(|name| !name.is_empty())
        {
            if cancellation.is_cancelled() {
                return cancelled_response(&context, &self.id);
            }
            let judge = match self.factory.create_agent(judge_name) {
                Ok(agent) => agent,
                Err(error) => return failure_response(&context, &self.id, error.message),
            };
            let (judge_context, usage) = child_context(&context, judge.id());
            let mut judge_messages = transcript;
            judge_messages.push(AgentMessage::user(
                "You are the judge. Review the debate above and provide the final, synthesized answer. Consider all perspectives and produce the best possible response to the original query."
            ));
            let response = judge.run(judge_messages, judge_context, cancellation).await;
            finish_usage(&mut context, &usage, Usage::default(), Some(&response));
            return with_parent_usage(response, &context);
        }

        let content = transcript
            .iter()
            .rev()
            .find(|message| message.role == "assistant")
            .map(AgentMessage::text)
            .unwrap_or_else(|| "Debate completed with no output".to_owned());
        with_parent_usage(
            AgentResponse::success(orchestrator_id(&context, &self.id), content, None),
            &context,
        )
    }

    fn execute_streaming(
        &self,
        messages: Vec<AgentMessage>,
        context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> UpdateStream {
        let this = self.clone();
        Box::pin(stream! {
            let response = this.execute(messages, context, cancellation).await;
            yield AgentResponseUpdate::message_start(&response.agent_id, None);
            yield AgentResponseUpdate::content_update(&response.agent_id, response.content);
            yield AgentResponseUpdate::loop_complete(&response.agent_id, Some("Debate complete".to_owned()), None);
        })
    }
}

#[derive(Clone)]
pub struct RouterOrchestrator {
    id: String,
    factory: AgentFactory,
    provider: Arc<dyn AIProvider>,
    options: OrchestratorOptions,
}

impl RouterOrchestrator {
    pub fn new(
        factory: AgentFactory,
        provider: Arc<dyn AIProvider>,
        options: OrchestratorOptions,
    ) -> Self {
        Self {
            id: new_id(),
            factory,
            provider,
            options,
        }
    }

    pub fn options(&self) -> &OrchestratorOptions {
        &self.options
    }

    async fn route(
        &self,
        messages: &[AgentMessage],
        context: &mut AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<String> {
        let descriptions = self
            .options
            .agent_names
            .iter()
            .map(|name| {
                if let Some(agent) = self.factory.try_get_agent(name) {
                    format!(
                        "- {name}: {}",
                        agent.description().as_deref().unwrap_or("No description")
                    )
                } else {
                    format!("- {name}: (available)")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let last_user = messages
            .iter()
            .rev()
            .find(|message| message.role == "user")
            .map(AgentMessage::text)
            .unwrap_or_default();
        let recent: Vec<_> = messages
            .iter()
            .filter(|message| message.role == "user" || message.role == "assistant")
            .rev()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let recent_context = if recent.len() > 1 {
            let lines = recent
                .iter()
                .map(|message| {
                    let mut text = message.text();
                    if text.chars().count() > 200 {
                        text = format!("{}...", text.chars().take(200).collect::<String>());
                    }
                    format!("  [{}]: {text}", message.role)
                })
                .collect::<Vec<_>>()
                .join("\n");
            format!("\n\nRecent conversation context:\n{lines}")
        } else {
            String::new()
        };
        let hint = context.get_state::<String>(LAST_ROUTED_AGENT)
            .filter(|previous| !previous.is_empty())
            .map(|previous| format!(
                "\nNote: The previous message was handled by '{previous}'. If the user's message is a continuation (e.g. \"continue\", \"fix that\", \"go on\"), prefer routing to the same agent unless the topic clearly changed."
            ))
            .unwrap_or_default();
        let prompt = format!(
            "You are a routing agent. Based on the user's message and conversation context, decide which agent should handle it.\nAvailable agents:\n{descriptions}{hint}{recent_context}\n\nRespond ONLY with JSON: {{\"agent\": \"AgentName\", \"reason\": \"brief reason\"}}\n\nUser message: {last_user}"
        );
        let routing_messages = vec![
            AgentMessage::system("You are a routing agent. Respond only with valid JSON."),
            AgentMessage::user(prompt),
        ];

        let decision = self
            .provider
            .send_message(routing_messages, context.clone(), cancellation)
            .await;
        if let Ok(response) = &decision {
            Usage::from_response(response).add_to(context);
            let content = strip_markdown_fence(response.content.trim());
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&content) {
                if let Some(name) = value.get("agent").and_then(serde_json::Value::as_str) {
                    if !name.is_empty() && self.factory.try_get_agent(name).is_some() {
                        context.set_state(LAST_ROUTED_AGENT, name.to_owned());
                        return Ok(name.to_owned());
                    }
                }
            }
        }
        self.options.agent_names.first().cloned().ok_or_else(|| {
            AgentError::new(ErrorKind::Orchestration, "No agents configured for routing")
        })
    }
}

fn strip_markdown_fence(content: &str) -> String {
    if !content.starts_with("```") {
        return content.to_owned();
    }
    let Some(first_newline) = content.find('\n') else {
        return content.to_owned();
    };
    let Some(last_fence) = content.rfind("```") else {
        return content.to_owned();
    };
    if last_fence <= first_newline {
        return content.to_owned();
    }
    content[first_newline + 1..last_fence].trim().to_owned()
}

#[async_trait]
impl Orchestrator for RouterOrchestrator {
    fn id(&self) -> &str {
        &self.id
    }
    fn name(&self) -> &str {
        "Router"
    }
    fn orchestration_type(&self) -> OrchestrationType {
        OrchestrationType::Router
    }

    fn agents(&self) -> Result<Vec<Arc<dyn AgentRunner>>> {
        self.options
            .agent_names
            .iter()
            .map(|name| self.factory.create_agent(name))
            .collect()
    }

    async fn execute(
        &self,
        messages: Vec<AgentMessage>,
        mut context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> AgentResponse {
        let agent_name = match self
            .route(&messages, &mut context, cancellation.clone())
            .await
        {
            Ok(name) => name,
            Err(error) => return failure_response(&context, &self.id, error.message),
        };
        if cancellation.is_cancelled() {
            return cancelled_response(&context, &self.id);
        }
        let agent = match self.factory.create_agent(&agent_name) {
            Ok(agent) => agent,
            Err(error) => return failure_response(&context, &self.id, error.message),
        };
        let (agent_context, usage) = child_context(&context, agent.id());
        let response = agent.run(messages, agent_context, cancellation).await;
        finish_usage(&mut context, &usage, Usage::default(), Some(&response));
        with_parent_usage(response, &context)
    }

    fn execute_streaming(
        &self,
        messages: Vec<AgentMessage>,
        mut context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> UpdateStream {
        let this = self.clone();
        Box::pin(stream! {
            let agent_name = match this.route(&messages, &mut context, cancellation.clone()).await {
                Ok(name) => name,
                Err(error) => {
                    yield AgentResponseUpdate::error_update(&this.id, error.message, error.code, error.recoverable);
                    yield AgentResponseUpdate::loop_complete(&this.id, Some("Orchestration failed".to_owned()), None);
                    return;
                }
            };
            if cancellation.is_cancelled() {
                yield AgentResponseUpdate::cancellation(&this.id, "operation cancelled");
                yield AgentResponseUpdate::loop_complete(&this.id, Some("Cancelled".to_owned()), None);
                return;
            }
            let agent = match this.factory.create_agent(&agent_name) {
                Ok(agent) => agent,
                Err(error) => {
                    yield AgentResponseUpdate::error_update(&this.id, error.message, error.code, error.recoverable);
                    yield AgentResponseUpdate::loop_complete(&this.id, Some("Orchestration failed".to_owned()), None);
                    return;
                }
            };
            yield handoff(&this.id, format!("Routing to {agent_name}"), None);
            let (agent_context, usage) = child_context(&context, agent.id());
            let mut streamed_usage = Usage::default();
            let mut updates = agent.run_streaming(messages, agent_context, cancellation);
            while let Some(update) = updates.next().await {
                streamed_usage.observe_update(&update);
                yield update;
            }
            finish_usage(&mut context, &usage, streamed_usage, None);
        })
    }
}
