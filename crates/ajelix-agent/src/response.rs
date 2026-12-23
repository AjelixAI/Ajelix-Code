use crate::message::{AgentContentPart, AgentMessage};
use crate::tools::ToolExecutionRecord;
use futures::Stream;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::pin::Pin;
use uuid::Uuid;

pub type Metadata = BTreeMap<String, Value>;
pub type UpdateStream = Pin<Box<dyn Stream<Item = AgentResponseUpdate> + Send + 'static>>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentResponse {
    pub agent_id: String,
    pub content: String,
    pub reasoning: Option<String>,
    pub messages: Vec<AgentMessage>,
    pub tool_executions: Vec<ToolExecutionRecord>,
    pub cost: f64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub is_complete: bool,
    pub continuation_token: Option<String>,
    pub error_message: Option<String>,
}

impl AgentResponse {
    pub fn success(
        agent_id: impl Into<String>,
        content: impl Into<String>,
        reasoning: Option<String>,
    ) -> Self {
        Self::base(agent_id.into(), content.into(), reasoning)
    }

    pub fn error(agent_id: impl Into<String>, error: impl Into<String>) -> Self {
        let mut response = Self::base(agent_id.into(), String::new(), None);
        response.error_message = Some(error.into());
        response
    }

    pub fn incomplete(agent_id: impl Into<String>, continuation_token: impl Into<String>) -> Self {
        let mut response = Self::base(agent_id.into(), String::new(), None);
        response.continuation_token = Some(continuation_token.into());
        response.is_complete = false;
        response
    }

    pub fn empty(agent_id: impl Into<String>) -> Self {
        Self::base(agent_id.into(), String::new(), None)
    }

    pub fn is_error(&self) -> bool {
        self.error_message.is_some()
    }

    fn base(agent_id: String, content: String, reasoning: Option<String>) -> Self {
        Self {
            agent_id,
            content,
            reasoning,
            messages: Vec::new(),
            tool_executions: Vec::new(),
            cost: 0.0,
            prompt_tokens: 0,
            completion_tokens: 0,
            is_complete: true,
            continuation_token: None,
            error_message: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateType {
    MessageStart,
    Content,
    Reasoning,
    ToolCallDelta,
    ToolCallStart,
    ToolCallsStart,
    ToolCallExecuting,
    ToolCallComplete,
    ToolCallsEnd,
    TurnComplete,
    MessageComplete,
    LoopComplete,
    Checkpoint,
    Error,
    Cancellation,
    AgentHandoff,
    BudgetExceeded,
    RetryingAfterError,
    StreamReset,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentResponseUpdate {
    pub agent_id: String,
    #[serde(rename = "type")]
    pub kind: UpdateType,
    pub content: Option<String>,
    pub reasoning: Option<String>,
    pub tool_call: Option<ToolCallUpdate>,
    pub tool_call_delta: Option<ToolCallDeltaUpdate>,
    pub error: Option<ErrorUpdate>,
    pub continuation_token: Option<String>,
    pub metadata: Option<Metadata>,
}

impl AgentResponseUpdate {
    fn new(agent_id: impl Into<String>, kind: UpdateType) -> Self {
        Self {
            agent_id: agent_id.into(),
            kind,
            content: None,
            reasoning: None,
            tool_call: None,
            tool_call_delta: None,
            error: None,
            continuation_token: None,
            metadata: None,
        }
    }

    pub fn content_update(id: &str, content: impl Into<String>) -> Self {
        let mut update = Self::new(id, UpdateType::Content);
        update.content = Some(content.into());
        update
    }

    pub fn reasoning_update(id: &str, reasoning: impl Into<String>) -> Self {
        let mut update = Self::new(id, UpdateType::Reasoning);
        update.reasoning = Some(reasoning.into());
        update
    }

    pub fn message_start(id: &str, metadata: Option<Metadata>) -> Self {
        let mut update = Self::new(id, UpdateType::MessageStart);
        update.metadata = metadata;
        update
    }

    pub fn message_complete(id: &str, content: Option<String>, reasoning: Option<String>) -> Self {
        let mut update = Self::new(id, UpdateType::MessageComplete);
        update.content = content;
        update.reasoning = reasoning;
        update
    }

    pub fn tool_call_delta(
        id: &str,
        index: usize,
        name: Option<String>,
        delta: String,
        so_far: String,
    ) -> Self {
        let mut update = Self::new(id, UpdateType::ToolCallDelta);
        update.tool_call_delta = Some(ToolCallDeltaUpdate {
            index,
            tool_name: name,
            arguments_delta: delta,
            arguments_so_far: so_far,
        });
        update
    }

    pub fn tool_call_start(id: &str, call_id: &str, name: &str) -> Self {
        let mut update = Self::new(id, UpdateType::ToolCallStart);
        update.tool_call = Some(ToolCallUpdate::new(call_id, name));
        update
    }

    pub fn tool_calls_start(id: &str, names: Vec<String>) -> Self {
        let mut update = Self::new(id, UpdateType::ToolCallsStart);
        update.metadata = Some(BTreeMap::from([("tools".into(), serde_json::json!(names))]));
        update
    }

    pub fn tool_call_executing(id: &str, call_id: &str, name: &str, arguments: &str) -> Self {
        let mut update = Self::new(id, UpdateType::ToolCallExecuting);
        let mut call = ToolCallUpdate::new(call_id, name);
        call.arguments = Some(arguments.to_owned());
        update.tool_call = Some(call);
        update
    }

    pub fn tool_call_complete(
        id: &str,
        call_id: &str,
        name: &str,
        result: &str,
        is_error: bool,
        parts: Option<Vec<AgentContentPart>>,
    ) -> Self {
        Self::tool_call_complete_with(id, call_id, name, result, is_error, parts, None)
    }

    /// Same as `tool_call_complete`, plus structured result facts for the UI.
    /// Kept as a separate constructor so existing call sites stay unchanged.
    #[allow(clippy::too_many_arguments)]
    pub fn tool_call_complete_with(
        id: &str,
        call_id: &str,
        name: &str,
        result: &str,
        is_error: bool,
        parts: Option<Vec<AgentContentPart>>,
        metadata: Option<Metadata>,
    ) -> Self {
        let mut update = Self::new(id, UpdateType::ToolCallComplete);
        let mut call = ToolCallUpdate::new(call_id, name);
        call.result = Some(result.to_owned());
        call.is_error = is_error;
        call.content_parts = parts;
        call.metadata = metadata;
        update.tool_call = Some(call);
        update
    }

    pub fn tool_calls_end(id: &str, reason: Option<String>) -> Self {
        let mut update = Self::new(id, UpdateType::ToolCallsEnd);
        update.metadata =
            reason.map(|value| BTreeMap::from([("reason".into(), Value::String(value))]));
        update
    }

    pub fn turn_complete(id: &str, iteration: usize) -> Self {
        let mut update = Self::new(id, UpdateType::TurnComplete);
        update.metadata = Some(BTreeMap::from([
            ("iteration".into(), serde_json::json!(iteration)),
            ("hasMoreTurns".into(), Value::Bool(true)),
        ]));
        update
    }

    pub fn turn_complete_with_usage(
        id: &str,
        iteration: usize,
        prompt_tokens: u64,
        completion_tokens: u64,
        cached_tokens: u64,
        cost: f64,
    ) -> Self {
        let mut update = Self::turn_complete(id, iteration);
        if let Some(meta) = update.metadata.as_mut() {
            if prompt_tokens > 0 || completion_tokens > 0 || cached_tokens > 0 {
                meta.insert("promptTokens".into(), serde_json::json!(prompt_tokens));
                meta.insert(
                    "completionTokens".into(),
                    serde_json::json!(completion_tokens),
                );
                meta.insert("cachedTokens".into(), serde_json::json!(cached_tokens));
                meta.insert("cost".into(), serde_json::json!(cost));
            }
        }
        update
    }

    pub fn error_update(
        id: &str,
        message: impl Into<String>,
        code: Option<String>,
        recoverable: bool,
    ) -> Self {
        let mut update = Self::new(id, UpdateType::Error);
        update.error = Some(ErrorUpdate {
            message: message.into(),
            code,
            is_recoverable: recoverable,
            recovery_suggestion: None,
        });
        update
    }

    pub fn cancellation(id: &str, reason: impl Into<String>) -> Self {
        let mut update = Self::new(id, UpdateType::Cancellation);
        update.content = Some(reason.into());
        update
    }

    pub fn retrying(
        id: &str,
        attempt: u32,
        max_attempts: u32,
        delay_ms: u64,
        reason: &str,
    ) -> Self {
        let mut update = Self::new(id, UpdateType::RetryingAfterError);
        update.metadata = Some(BTreeMap::from([
            ("attempt".into(), serde_json::json!(attempt)),
            ("maxAttempts".into(), serde_json::json!(max_attempts)),
            ("delayMs".into(), serde_json::json!(delay_ms)),
            ("reason".into(), Value::String(reason.to_owned())),
        ]));
        update
    }

    pub fn stream_reset(id: &str, reason: impl Into<String>) -> Self {
        let mut update = Self::new(id, UpdateType::StreamReset);
        update.content = Some(reason.into());
        update
    }

    pub fn loop_complete(id: &str, summary: Option<String>, metadata: Option<Metadata>) -> Self {
        let mut update = Self::new(id, UpdateType::LoopComplete);
        update.content = summary;
        update.metadata = metadata;
        update
    }

    pub fn checkpoint(id: &str, message_id: Uuid, content: impl Into<String>) -> Self {
        let mut update = Self::new(id, UpdateType::Checkpoint);
        update.content = Some(content.into());
        update.metadata = Some(BTreeMap::from([(
            "messageId".into(),
            serde_json::json!(message_id),
        )]));
        update
    }

    pub fn checkpoint_phase(
        id: &str,
        phase: &str,
        content: impl Into<String>,
        before_tokens: u64,
        after_tokens: Option<u64>,
        compacted: Option<bool>,
    ) -> Self {
        let mut update = Self::new(id, UpdateType::Checkpoint);
        update.content = Some(content.into());
        let mut meta = Metadata::from([
            ("phase".into(), serde_json::json!(phase)),
            ("beforeTokens".into(), serde_json::json!(before_tokens)),
        ]);
        if let Some(after) = after_tokens {
            meta.insert("afterTokens".into(), serde_json::json!(after));
        }
        if let Some(c) = compacted {
            meta.insert("compacted".into(), serde_json::json!(c));
        }
        update.metadata = Some(meta);
        update
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolCallUpdate {
    pub tool_call_id: Option<String>,
    pub tool_name: Option<String>,
    pub arguments: Option<String>,
    pub result: Option<String>,
    pub is_error: bool,
    pub content_parts: Option<Vec<AgentContentPart>>,
    pub consecutive_count: usize,
    /// Structured facts about the RESULT, for the UI rather than the model.
    /// A file edit carries `added`/`removed`/`created` here so a transcript row
    /// can read `+3 −1` instead of the size of the body that was written.
    pub metadata: Option<Metadata>,
}

impl ToolCallUpdate {
    fn new(call_id: &str, name: &str) -> Self {
        Self {
            tool_call_id: Some(call_id.to_owned()),
            tool_name: Some(name.to_owned()),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallDeltaUpdate {
    pub index: usize,
    pub tool_name: Option<String>,
    pub arguments_delta: String,
    pub arguments_so_far: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorUpdate {
    pub message: String,
    pub code: Option<String>,
    pub is_recoverable: bool,
    pub recovery_suggestion: Option<String>,
}
