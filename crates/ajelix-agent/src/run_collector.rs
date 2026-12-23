use crate::message::{AgentContent, AgentMessage, AgentToolCall};
use crate::response::{AgentResponse, AgentResponseUpdate, UpdateType};
use crate::tools::ToolExecutionRecord;
use chrono::{Duration, Utc};
use std::collections::HashSet;
use uuid::Uuid;

/// Rebuilds non-streaming responses and durable assistant/tool rows from the
/// exact public update stream. Keeping one collector prevents the direct and
/// store-driven entry points from drifting apart.
#[derive(Clone, Debug)]
pub(crate) struct RunCollector {
    agent_id: String,
    model: String,
    current_content: String,
    current_reasoning: String,
    fallback_content: String,
    fallback_reasoning: String,
    messages: Vec<AgentMessage>,
    pending_calls: Vec<AgentToolCall>,
    pending_results: Vec<AgentMessage>,
    executions: Vec<ToolExecutionRecord>,
    message_complete: Option<(Option<String>, Option<String>)>,
    error: Option<String>,
    total_cost: f64,
    prompt_tokens: u64,
    completion_tokens: u64,
}

impl RunCollector {
    pub fn new(agent_id: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            agent_id: agent_id.into(),
            model: model.into(),
            current_content: String::new(),
            current_reasoning: String::new(),
            fallback_content: String::new(),
            fallback_reasoning: String::new(),
            messages: Vec::new(),
            pending_calls: Vec::new(),
            pending_results: Vec::new(),
            executions: Vec::new(),
            message_complete: None,
            error: None,
            total_cost: 0.0,
            prompt_tokens: 0,
            completion_tokens: 0,
        }
    }

    pub fn apply(&mut self, update: &AgentResponseUpdate) {
        match update.kind {
            UpdateType::Content => {
                if let Some(content) = &update.content {
                    self.current_content.push_str(content);
                    self.fallback_content.push_str(content);
                }
            }
            UpdateType::Reasoning => {
                if let Some(reasoning) = &update.reasoning {
                    self.current_reasoning.push_str(reasoning);
                    self.fallback_reasoning.push_str(reasoning);
                }
            }
            UpdateType::StreamReset => {
                self.current_content.clear();
                self.current_reasoning.clear();
                self.fallback_content.clear();
                self.fallback_reasoning.clear();
            }
            UpdateType::ToolCallExecuting => {
                if let Some(call) = &update.tool_call {
                    self.pending_calls.push(AgentToolCall::new(
                        call.tool_call_id.clone().unwrap_or_default(),
                        0,
                        call.tool_name.clone().unwrap_or_default(),
                        call.arguments.clone().unwrap_or_else(|| "{}".into()),
                    ));
                }
            }
            UpdateType::ToolCallComplete => {
                if let Some(call) = &update.tool_call {
                    let content = match (&call.content_parts, &call.result) {
                        (Some(parts), _) => Some(AgentContent::Parts(parts.clone())),
                        (None, result) => {
                            Some(AgentContent::Text(result.clone().unwrap_or_default()))
                        }
                    };
                    let mut message = AgentMessage::new(
                        "tool",
                        content.unwrap_or(AgentContent::Text(String::new())),
                    );
                    message.tool_call_id = call.tool_call_id.clone();
                    message.name = call.tool_name.clone();
                    message.model = nonempty(&self.model);
                    message.created_at = Utc::now();
                    self.pending_results.push(message);
                    self.executions.push(ToolExecutionRecord {
                        tool_call_id: call.tool_call_id.clone().unwrap_or_default(),
                        tool_name: call.tool_name.clone().unwrap_or_default(),
                        arguments: String::new(),
                        result: call.result.clone().unwrap_or_default(),
                        is_error: call.is_error,
                        ..Default::default()
                    });
                }
            }
            UpdateType::TurnComplete => {
                let steered: Vec<String> = update
                    .metadata
                    .as_ref()
                    .and_then(|m| m.get("steeredMessages"))
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                if self.pending_calls.is_empty() && !steered.is_empty() {
                    if !self.current_content.is_empty() || !self.current_reasoning.is_empty() {
                        let mut assistant = AgentMessage::assistant(self.current_content.clone());
                        if self.current_content.is_empty() {
                            assistant.content = None;
                        }
                        assistant.reasoning = (!self.current_reasoning.is_empty())
                            .then(|| self.current_reasoning.clone());
                        assistant.model = nonempty(&self.model);
                        self.messages.push(assistant);
                    }
                    self.current_content.clear();
                    self.current_reasoning.clear();
                } else {
                    self.flush_turn(None);
                }
                if !steered.is_empty() {
                    self.fallback_content.clear();
                    self.fallback_reasoning.clear();
                    for text in steered {
                        self.messages.push(AgentMessage::user(text));
                    }
                }
            }
            UpdateType::MessageComplete => {
                self.message_complete = Some((update.content.clone(), update.reasoning.clone()));
            }
            UpdateType::Error => {
                if let Some(error) = &update.error {
                    self.error = Some(error.message.clone());
                }
            }
            UpdateType::Cancellation => self.error = update.content.clone(),
            UpdateType::LoopComplete => {
                if let Some(metadata) = &update.metadata {
                    self.total_cost = metadata
                        .get("totalCost")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(self.total_cost);
                    self.prompt_tokens = metadata
                        .get("totalPromptTokens")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(self.prompt_tokens);
                    self.completion_tokens = metadata
                        .get("totalCompletionTokens")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(self.completion_tokens);
                }
            }
            _ => {}
        }
    }

    fn flush_turn(&mut self, parent: Option<Uuid>) {
        if self.pending_calls.is_empty() {
            if parent.is_some() {
                self.pending_results.clear();
            }
            return;
        }
        fill_missing_results(
            &self.pending_calls,
            &mut self.pending_results,
            &self.model,
            parent,
            false,
        );
        let assistant_time = self
            .pending_results
            .iter()
            .map(|m| m.created_at)
            .min()
            .map(|time| time - Duration::milliseconds(1))
            .unwrap_or_else(Utc::now);
        let mut assistant = AgentMessage::new(
            "assistant",
            if self.current_content.is_empty() {
                AgentContent::Text(String::new())
            } else {
                AgentContent::Text(self.current_content.clone())
            },
        );
        if self.current_content.is_empty() {
            assistant.content = None;
        }
        assistant.reasoning =
            (!self.current_reasoning.is_empty()).then(|| self.current_reasoning.clone());
        assistant.tool_calls = Some(self.pending_calls.clone());
        assistant.model = nonempty(&self.model);
        assistant.created_at = assistant_time;
        assistant.parent_message_id = parent;
        self.messages.push(assistant);
        for mut message in self.pending_results.drain(..) {
            if message.parent_message_id.is_none() {
                message.parent_message_id = parent;
            }
            self.messages.push(message);
        }
        self.pending_calls.clear();
        self.current_content.clear();
        self.current_reasoning.clear();
    }

    pub fn response(self) -> AgentResponse {
        let (final_content, final_reasoning) = match self.message_complete {
            Some((content, reasoning)) => (content.unwrap_or_default(), reasoning),
            None if !self.current_content.is_empty() || !self.current_reasoning.is_empty() => (
                self.current_content.clone(),
                (!self.current_reasoning.is_empty()).then(|| self.current_reasoning.clone()),
            ),
            None => (
                self.fallback_content.clone(),
                (!self.fallback_reasoning.is_empty()).then(|| self.fallback_reasoning.clone()),
            ),
        };
        let mut response = AgentResponse::success(self.agent_id, final_content, final_reasoning);
        response.messages = self.messages;
        response.tool_executions = self.executions;
        response.cost = self.total_cost;
        response.prompt_tokens = self.prompt_tokens;
        response.completion_tokens = self.completion_tokens;
        response.error_message = self.error;
        response
    }

    /// Drain all already-completed turns (flushed at `TurnComplete`) so callers
    /// can persist each turn incrementally during long runs instead of holding
    /// everything in RAM until the run finishes.
    pub fn drain_completed(&mut self, parent: Uuid) -> Vec<AgentMessage> {
        let mut drained = std::mem::take(&mut self.messages);
        for message in &mut drained {
            if message.parent_message_id.is_none() {
                message.parent_message_id = Some(parent);
            }
        }
        drained
    }

    /// Re-queue previously drained messages at the front if a mid-run store
    /// write failed transiently, so `into_messages` retries them at run end.
    pub fn restore_unsaved(&mut self, mut messages: Vec<AgentMessage>) {
        messages.append(&mut self.messages);
        self.messages = messages;
    }

    /// Consumes the collector and returns every new row exactly once. Pending
    /// calls receive synthetic tool errors so a cancelled run never persists an
    /// invalid assistant-with-unanswered-tools group.
    pub fn into_messages(mut self, parent: Uuid) -> Vec<AgentMessage> {
        for message in &mut self.messages {
            if message.parent_message_id.is_none() {
                message.parent_message_id = Some(parent);
            }
        }
        self.flush_turn(Some(parent));
        if !self.current_content.is_empty() || !self.current_reasoning.is_empty() {
            let mut assistant = AgentMessage::assistant(self.current_content.clone());
            if self.current_content.is_empty() {
                assistant.content = None;
            }
            assistant.reasoning =
                (!self.current_reasoning.is_empty()).then(|| self.current_reasoning.clone());
            assistant.model = nonempty(&self.model);
            assistant.parent_message_id = Some(parent);
            self.messages.push(assistant);
        }
        self.messages
    }
}

fn fill_missing_results(
    calls: &[AgentToolCall],
    results: &mut Vec<AgentMessage>,
    model: &str,
    parent: Option<Uuid>,
    final_cancellation: bool,
) {
    let completed = results
        .iter()
        .filter_map(|message| message.tool_call_id.clone())
        .collect::<HashSet<_>>();
    for call in calls {
        if completed.contains(&call.id) {
            continue;
        }
        let content = if call.function.name == "question" && !call.function.arguments.is_empty() {
            format!("AJELIX_UNANSWERED_QUESTION:{}", call.function.arguments)
        } else if final_cancellation {
            "Tool execution was interrupted (stream cancelled or connection lost).".into()
        } else {
            "Tool execution was interrupted.".into()
        };
        let mut message = AgentMessage::tool(&call.id, &call.function.name, content);
        message.model = nonempty(model);
        message.parent_message_id = parent;
        results.push(message);
    }
}

fn nonempty(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_owned())
}
