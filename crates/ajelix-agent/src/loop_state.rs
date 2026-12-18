use crate::message::AgentToolCall;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoopStatus {
    Running,
    Continue,
    ToolCall,
    Completed,
    MaxDepthExceeded,
    MaxToolCallsExceeded,
    Timeout,
    Error,
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct PartialToolCallBuilder {
    pub index: usize,
    pub id: Option<String>,
    pub name: Option<String>,
    pub arrival_order: usize,
    arguments: String,
}

impl PartialToolCallBuilder {
    pub fn new(index: usize, arrival_order: usize) -> Self {
        Self {
            index,
            id: None,
            name: None,
            arrival_order,
            arguments: String::new(),
        }
    }

    pub fn apply(&mut self, id: Option<&str>, name: Option<&str>, arguments: Option<&str>) {
        if let Some(id) = id.filter(|v| !v.is_empty()) {
            self.id = Some(id.to_owned());
        }
        if let Some(name) = name.filter(|v| !v.is_empty()) {
            self.name = Some(name.to_owned());
        }
        if let Some(arguments) = arguments.filter(|v| !v.is_empty()) {
            self.arguments.push_str(arguments);
        }
    }

    pub fn arguments_so_far(&self) -> &str {
        &self.arguments
    }
    pub fn arguments_len(&self) -> usize {
        self.arguments.len()
    }

    pub fn build(&self) -> AgentToolCall {
        AgentToolCall::new(
            self.id
                .clone()
                .unwrap_or_else(|| format!("call_{}", Uuid::new_v4().simple())),
            self.index,
            self.name.clone().unwrap_or_else(|| "unknown".into()),
            self.arguments.clone(),
        )
    }
}

#[derive(Debug, Clone)]
pub struct LoopState {
    pub status: LoopStatus,
    pub iteration: usize,
    pub content: String,
    pub reasoning: String,
    pub tool_calls: Vec<AgentToolCall>,
    pub executed_tools: Vec<crate::tools::ToolExecutionRecord>,
    pub tool_call_builders: HashMap<String, PartialToolCallBuilder>,
    pub finish_reason: Option<String>,
    /// Consecutive turns whose batch produced no observable progress. "Progress"
    /// is a change in either the request or its result: a re-read after an edit
    /// changes the file, and polling a job changes its output. Counting identical
    /// REQUESTS alone made legitimate polling look like a loop.
    pub consecutive_tool_count: usize,
    pub last_tool_call_hash: Option<String>,
    /// Consecutive turns where EVERY tool call returned an error (even with
    /// slightly different arguments). Triggers a non-fatal recovery nudge every
    /// 3 consecutive error turns so models step back instead of burning turns.
    pub consecutive_error_turns: usize,
    pub empty_response_count: u32,
    pub iteration_cost: f64,
    pub iteration_prompt_tokens: u64,
    pub iteration_completion_tokens: u64,
    pub iteration_cached_tokens: u64,
    pub total_cost: f64,
    pub total_prompt_tokens: u64,
    pub total_completion_tokens: u64,
    pub total_cached_tokens: u64,
    pub error_message: Option<String>,
    pub exception: Option<crate::AgentError>,
    pub message_id: Option<String>,
}

impl Default for LoopState {
    fn default() -> Self {
        Self {
            status: LoopStatus::Running,
            iteration: 0,
            content: String::new(),
            reasoning: String::new(),
            tool_calls: Vec::new(),
            executed_tools: Vec::new(),
            tool_call_builders: HashMap::new(),
            finish_reason: None,
            consecutive_tool_count: 0,
            last_tool_call_hash: None,
            consecutive_error_turns: 0,
            empty_response_count: 0,
            iteration_cost: 0.0,
            iteration_prompt_tokens: 0,
            iteration_completion_tokens: 0,
            iteration_cached_tokens: 0,
            total_cost: 0.0,
            total_prompt_tokens: 0,
            total_completion_tokens: 0,
            total_cached_tokens: 0,
            error_message: None,
            exception: None,
            message_id: None,
        }
    }
}

impl LoopState {
    pub fn reset(&mut self) {
        self.status = LoopStatus::Running;
        self.reset_for_retry();
    }

    pub fn reset_for_retry(&mut self) {
        self.content.clear();
        self.reasoning.clear();
        self.tool_calls.clear();
        self.tool_call_builders.clear();
        self.finish_reason = None;
        self.iteration_cost = 0.0;
        self.iteration_prompt_tokens = 0;
        self.iteration_completion_tokens = 0;
        self.iteration_cached_tokens = 0;
        self.error_message = None;
        self.exception = None;
    }

    pub fn accumulate_totals(&mut self) {
        self.total_cost += self.iteration_cost;
        self.total_prompt_tokens += self.iteration_prompt_tokens;
        self.total_completion_tokens += self.iteration_completion_tokens;
        self.total_cached_tokens += self.iteration_cached_tokens;
    }

    pub fn apply_tool_delta(
        &mut self,
        index: usize,
        id: Option<&str>,
        name: Option<&str>,
        arguments: Option<&str>,
    ) -> String {
        // Providers occasionally reuse an index for distinct calls. IDs disambiguate
        // those calls; an early id-less call is parked and promoted when its ID arrives.
        let pending_key = format!("{index}:__pending");
        let key = match id.filter(|v| !v.is_empty()) {
            Some(id) => {
                let key = format!("{index}:{id}");
                if !self.tool_call_builders.contains_key(&key) {
                    if let Some(pending) = self.tool_call_builders.remove(&pending_key) {
                        if pending.id.is_none() {
                            self.tool_call_builders.insert(key.clone(), pending);
                        } else {
                            self.tool_call_builders.insert(pending_key, pending);
                        }
                    }
                }
                key
            }
            None if self.tool_call_builders.contains_key(&pending_key) => pending_key,
            None => self
                .tool_call_builders
                .iter()
                .filter(|(key, builder)| {
                    builder.index == index && key.starts_with(&format!("{index}:"))
                })
                .min_by_key(|(_, builder)| builder.arrival_order)
                .map(|(key, _)| key.clone())
                .unwrap_or(pending_key),
        };
        let arrival_order = self.tool_call_builders.len();
        let builder = self
            .tool_call_builders
            .entry(key)
            .or_insert_with(|| PartialToolCallBuilder::new(index, arrival_order));
        builder.apply(id, name, arguments);
        builder.arguments_so_far().to_owned()
    }

    pub fn finalize_tool_calls(&mut self) {
        if self.tool_call_builders.is_empty() {
            return;
        }
        let mut builders = self.tool_call_builders.values().collect::<Vec<_>>();
        builders.sort_by_key(|builder| builder.arrival_order);
        self.tool_calls = builders
            .into_iter()
            .map(PartialToolCallBuilder::build)
            .collect();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopAction {
    Continue,
    ExecuteTools,
    Complete,
    Terminate,
}

#[derive(Debug, Clone)]
pub struct LoopDecision {
    pub action: LoopAction,
    pub reason: Option<String>,
    pub updates: Vec<crate::response::AgentResponseUpdate>,
    pub messages_to_add: Vec<crate::message::AgentMessage>,
    pub should_break: bool,
    pub terminate_status: Option<LoopStatus>,
}

impl LoopDecision {
    fn new(action: LoopAction, should_break: bool, status: Option<LoopStatus>) -> Self {
        Self {
            action,
            reason: None,
            updates: Vec::new(),
            messages_to_add: Vec::new(),
            should_break,
            terminate_status: status,
        }
    }
    pub fn continue_run() -> Self {
        Self::new(LoopAction::Continue, false, None)
    }
    pub fn execute_tools() -> Self {
        Self::new(LoopAction::ExecuteTools, false, None)
    }
    pub fn complete() -> Self {
        Self::new(LoopAction::Complete, true, Some(LoopStatus::Completed))
    }
    pub fn terminate(status: LoopStatus, reason: impl Into<String>) -> Self {
        let mut decision = Self::new(LoopAction::Terminate, true, Some(status));
        decision.reason = Some(reason.into());
        decision
    }
    pub fn error(message: impl Into<String>) -> Self {
        Self::terminate(LoopStatus::Error, message)
    }
}
