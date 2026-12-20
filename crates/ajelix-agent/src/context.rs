use crate::defaults;
use crate::observer::LlmCallObserver;
use crate::steering::SteeringStop;
use crate::tools::AgentTool;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use std::any::Any;
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

pub mod state_keys {
    pub const SYSTEM_PROMPT_APPEND: &str = "SystemPromptAppend";
    pub const PLATFORM_SYSTEM_PROMPT: &str = "PlatformSystemPrompt";
    pub const PROMPT_MODE: &str = "PromptMode";
    pub const AGENT_SYSTEM_PROMPT: &str = "AgentSystemPrompt";
    pub const LLM_BASE_URL: &str = "llm.base_url";
    pub const LLM_API_KEY: &str = "llm.api_key";
    pub const VISION_MODEL: &str = "model.vision";
    pub const LLM_CALL_OBSERVER: &str = "llm.call_observer";
    pub const LLM_CALL_ATTEMPT: &str = "llm.call.attempt";
    pub const LLM_PROVIDER_NAME: &str = "llm.provider.name";
    pub const AGENT_ID: &str = "agent.id";
    pub const AGENT_KEY: &str = "agent.key";
}

/// Cloneable, run-local state bag. Values are typed like the SDK's object bag;
/// JSON-compatible values are retained by `serialize` and opaque host values
/// (locks, observers, clients) intentionally remain runtime-only.
#[derive(Clone, Default)]
pub struct StateBag {
    values: HashMap<String, Arc<dyn Any + Send + Sync>>,
}

impl StateBag {
    pub fn set<T: Any + Send + Sync>(&mut self, key: impl Into<String>, value: T) {
        self.values.insert(key.into(), Arc::new(value));
    }

    pub fn set_arc<T: Any + Send + Sync>(&mut self, key: impl Into<String>, value: Arc<T>) {
        self.values.insert(key.into(), value);
    }

    pub fn get<T: Any + Send + Sync>(&self, key: &str) -> Option<&T> {
        self.values.get(key)?.downcast_ref::<T>()
    }

    pub fn get_cloned<T: Any + Send + Sync + Clone>(&self, key: &str) -> Option<T> {
        self.get::<T>(key).cloned()
    }

    pub fn try_get<T: Any + Send + Sync>(&self, key: &str) -> Option<&T> {
        self.get(key)
    }
    pub fn clear(&mut self, key: &str) {
        self.values.remove(key);
    }
    pub fn contains(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }
    pub fn len(&self) -> usize {
        self.values.len()
    }
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn set_json(&mut self, key: impl Into<String>, value: Value) {
        self.set(key, value);
    }

    pub fn string(&self, key: &str) -> Option<&str> {
        self.get::<String>(key)
            .map(String::as_str)
            .or_else(|| self.get::<Value>(key)?.as_str())
    }

    pub fn u64(&self, key: &str) -> Option<u64> {
        self.get::<u64>(key)
            .copied()
            .or_else(|| self.get::<u32>(key).map(|v| u64::from(*v)))
            .or_else(|| self.get::<usize>(key).copied().map(|v| v as u64))
            .or_else(|| self.get::<Value>(key)?.as_u64())
    }

    pub fn to_json(&self) -> Map<String, Value> {
        let mut result = Map::new();
        for (key, value) in &self.values {
            let any = value.as_ref() as &dyn Any;
            let json = if let Some(v) = any.downcast_ref::<Value>() {
                Some(v.clone())
            } else if let Some(v) = any.downcast_ref::<String>() {
                Some(Value::String(v.clone()))
            } else if let Some(v) = any.downcast_ref::<bool>() {
                Some(Value::Bool(*v))
            } else if let Some(v) = any.downcast_ref::<u64>() {
                Some(serde_json::json!(v))
            } else if let Some(v) = any.downcast_ref::<u32>() {
                Some(serde_json::json!(v))
            } else if let Some(v) = any.downcast_ref::<usize>() {
                Some(serde_json::json!(v))
            } else if let Some(v) = any.downcast_ref::<i64>() {
                Some(serde_json::json!(v))
            } else if let Some(v) = any.downcast_ref::<i32>() {
                Some(serde_json::json!(v))
            } else {
                any.downcast_ref::<f64>().map(|v| serde_json::json!(v))
            };
            if let Some(json) = json {
                result.insert(key.clone(), json);
            }
        }
        result
    }

    pub fn from_json(values: Map<String, Value>) -> Self {
        let mut bag = Self::default();
        for (key, value) in values {
            bag.set_json(key, value);
        }
        bag
    }
}

impl fmt::Debug for StateBag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StateBag")
            .field("len", &self.values.len())
            .finish()
    }
}

#[derive(Clone)]
pub struct AgentRunContext {
    pub user_id: String,
    pub org_id: String,
    pub chat_id: Uuid,
    pub project_id: Uuid,
    pub model: String,
    pub web_search_enabled: bool,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub max_context_tokens: usize,
    pub auto_compaction_percent: usize,
    pub max_output_tokens: Option<usize>,
    pub reasoning_effort: Option<String>,
    pub current_agent_id: Option<String>,
    pub parent_agent_id: Option<String>,
    pub completed_agent_ids: Vec<String>,
    pub allowed_tools: Option<BTreeSet<String>>,
    pub run_tools: Option<Vec<Arc<dyn AgentTool>>>,
    pub state: StateBag,
    pub history_already_loaded: bool,
    pub total_cost: f64,
    pub total_prompt_tokens: u64,
    pub total_completion_tokens: u64,
    pub total_cached_tokens: u64,
    pub started_at: DateTime<Utc>,
    pub llm_observer: Option<Arc<dyn LlmCallObserver>>,
    pub steering: Option<Arc<SteeringStop>>,
}

impl fmt::Debug for AgentRunContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentRunContext")
            .field("user_id", &self.user_id)
            .field("org_id", &self.org_id)
            .field("chat_id", &self.chat_id)
            .field("project_id", &self.project_id)
            .field("model", &self.model)
            .field("max_context_tokens", &self.max_context_tokens)
            .field("current_agent_id", &self.current_agent_id)
            .field("state", &self.state)
            .field("steering", &self.steering)
            .finish_non_exhaustive()
    }
}

impl Default for AgentRunContext {
    fn default() -> Self {
        Self {
            user_id: String::new(),
            org_id: String::new(),
            chat_id: Uuid::nil(),
            project_id: Uuid::nil(),
            model: String::new(),
            web_search_enabled: false,
            temperature: None,
            top_p: None,
            max_context_tokens: defaults::provider::MAX_CONTEXT_TOKENS,
            auto_compaction_percent: defaults::memory::COMPACTION_TRIGGER_PERCENT,
            max_output_tokens: None,
            reasoning_effort: None,
            current_agent_id: None,
            parent_agent_id: None,
            completed_agent_ids: Vec::new(),
            allowed_tools: None,
            run_tools: None,
            state: StateBag::default(),
            history_already_loaded: false,
            total_cost: 0.0,
            total_prompt_tokens: 0,
            total_completion_tokens: 0,
            total_cached_tokens: 0,
            started_at: Utc::now(),
            llm_observer: None,
            steering: None,
        }
    }
}

impl AgentRunContext {
    pub fn get_state<T: Any + Send + Sync>(&self, key: &str) -> Option<&T> {
        self.state.get(key)
    }
    /// Take any messages queued for this run.
    ///
    /// Kept on the run context rather than a global so two runs cannot read each
    /// other's steering, and drained rather than peeked so a message is
    /// delivered exactly once.
    pub fn drain_steering(&mut self) -> Vec<String> {
        self.state
            .get_cloned::<crate::injection::SteeringQueue>(crate::injection::STEERING_QUEUE_KEY)
            .map(|queue| queue.drain())
            .unwrap_or_default()
    }

    pub fn set_state<T: Any + Send + Sync>(&mut self, key: impl Into<String>, value: T) {
        self.state.set(key, value);
    }
    pub fn clear_state(&mut self, key: &str) {
        self.state.clear(key);
    }

    pub fn allows_tool(&self, name: &str) -> bool {
        self.allowed_tools
            .as_ref()
            .is_none_or(|tools| tools.iter().any(|item| item.eq_ignore_ascii_case(name)))
    }

    pub fn clone_for_agent(&self, agent_id: impl Into<String>) -> Self {
        let mut cloned = self.clone();
        cloned.parent_agent_id = self.current_agent_id.clone();
        cloned.current_agent_id = Some(agent_id.into());
        cloned.allowed_tools = None;
        cloned.run_tools = None;
        cloned.total_cost = 0.0;
        cloned.total_prompt_tokens = 0;
        cloned.total_completion_tokens = 0;
        cloned.total_cached_tokens = 0;
        cloned
    }

    pub fn serialize(&self) -> Value {
        serde_json::json!({
            "UserId": self.user_id, "OrgId": self.org_id, "ChatId": self.chat_id,
            "ProjectId": self.project_id, "Model": self.model,
            "WebSearchEnabled": self.web_search_enabled, "Temperature": self.temperature,
            "TopP": self.top_p, "MaxContextTokens": self.max_context_tokens,
            "AutoCompactionPercent": self.auto_compaction_percent,
            "MaxOutputTokens": self.max_output_tokens, "ReasoningEffort": self.reasoning_effort,
            "CurrentAgentId": self.current_agent_id, "ParentAgentId": self.parent_agent_id,
            "CompletedAgentIds": self.completed_agent_ids, "State": self.state.to_json(),
            "TotalCost": self.total_cost, "TotalPromptTokens": self.total_prompt_tokens,
            "TotalCompletionTokens": self.total_completion_tokens,
            "TotalCachedTokens": self.total_cached_tokens, "StartedAt": self.started_at,
        })
    }

    #[allow(clippy::field_reassign_with_default)]
    pub fn deserialize(value: &Value) -> crate::Result<Self> {
        let mut context = Self::default();
        context.user_id = string_field(value, "UserId").unwrap_or_default();
        context.org_id = string_field(value, "OrgId").unwrap_or_default();
        context.chat_id = uuid_field(value, "ChatId").unwrap_or_else(Uuid::nil);
        context.project_id = uuid_field(value, "ProjectId").unwrap_or_else(Uuid::nil);
        context.model = string_field(value, "Model").unwrap_or_default();
        context.web_search_enabled = value
            .get("WebSearchEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        context.temperature = value.get("Temperature").and_then(Value::as_f64);
        context.top_p = value.get("TopP").and_then(Value::as_f64);
        context.max_context_tokens = value
            .get("MaxContextTokens")
            .and_then(Value::as_u64)
            .unwrap_or(defaults::provider::MAX_CONTEXT_TOKENS as u64)
            as usize;
        context.auto_compaction_percent = value
            .get("AutoCompactionPercent")
            .and_then(Value::as_u64)
            .map(|v| {
                (v as usize).clamp(
                    defaults::memory::COMPACTION_TRIGGER_MIN_PERCENT,
                    defaults::memory::COMPACTION_TRIGGER_MAX_PERCENT,
                )
            })
            .unwrap_or(defaults::memory::COMPACTION_TRIGGER_PERCENT);
        context.max_output_tokens = value
            .get("MaxOutputTokens")
            .and_then(Value::as_u64)
            .map(|v| v as usize);
        context.reasoning_effort = string_field(value, "ReasoningEffort");
        context.current_agent_id = string_field(value, "CurrentAgentId");
        context.parent_agent_id = string_field(value, "ParentAgentId");
        context.completed_agent_ids = value
            .get("CompletedAgentIds")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(state) = value.get("State").and_then(Value::as_object) {
            context.state = StateBag::from_json(state.clone());
        }
        context.total_cost = value
            .get("TotalCost")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        context.total_prompt_tokens = value
            .get("TotalPromptTokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        context.total_completion_tokens = value
            .get("TotalCompletionTokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        context.total_cached_tokens = value
            .get("TotalCachedTokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if let Some(started) = string_field(value, "StartedAt") {
            context.started_at = DateTime::parse_from_rfc3339(&started)
                .map(|v| v.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now());
        }
        Ok(context)
    }
}

fn string_field(value: &Value, key: &str) -> Option<String> {
    value.get(key)?.as_str().map(str::to_owned)
}
fn uuid_field(value: &Value, key: &str) -> Option<Uuid> {
    Uuid::parse_str(value.get(key)?.as_str()?).ok()
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentRunOptions {
    pub model: Option<String>,
    pub web_search: bool,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub max_output_tokens: Option<usize>,
    pub reasoning_effort: Option<String>,
    pub max_context_tokens: Option<usize>,
    pub continuation_token: Option<String>,
    pub additional_properties: Option<HashMap<String, Value>>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AjelixRunOptions {
    pub base: AgentRunOptions,
    pub project_id: Option<Uuid>,
    pub chat_id: Option<Uuid>,
    pub skills: Option<Vec<String>>,
    pub project_context: Option<String>,
    pub project_name: Option<String>,
    pub mode: Option<String>,
}

pub fn resolve_model_role(context: &AgentRunContext, role_key: &str, sdk_default: &str) -> String {
    if let Some(model) = context
        .state
        .string(role_key)
        .filter(|v| !v.trim().is_empty())
    {
        return model.to_owned();
    }
    if context
        .state
        .string(state_keys::LLM_BASE_URL)
        .is_some_and(|v| !v.trim().is_empty())
        && !context.model.trim().is_empty()
    {
        return context.model.clone();
    }
    sdk_default.to_owned()
}

pub fn run_tool_active(context: &AgentRunContext, name: &str, legacy_default: bool) -> bool {
    match &context.run_tools {
        None => legacy_default,
        Some(tools) => tools
            .iter()
            .any(|tool| tool.name().eq_ignore_ascii_case(name)),
    }
}

#[derive(Debug, Clone, Default)]
pub struct AgentToolSet {
    names: BTreeSet<String>,
}

impl AgentToolSet {
    pub fn new(names: impl IntoIterator<Item = String>) -> Self {
        Self {
            names: names.into_iter().collect(),
        }
    }
    pub fn contains(&self, name: &str) -> bool {
        self.names
            .iter()
            .any(|item| item.eq_ignore_ascii_case(name))
    }
    pub fn len(&self) -> usize {
        self.names.len()
    }
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
    pub fn names(&self) -> &BTreeSet<String> {
        &self.names
    }
}
