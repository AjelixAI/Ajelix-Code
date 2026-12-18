//! Tool contracts, schema projection, bounded execution and frontend proxies.

use crate::context::{AgentRunContext, StateBag};
use crate::error::{AgentError, ErrorKind, Result};
use crate::message::{AgentContent, AgentContentPart, AgentMessage, AgentToolCall};
use crate::CancellationToken;
use async_trait::async_trait;
use chrono::Utc;
use futures::future::BoxFuture;
use futures::stream::{FuturesUnordered, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolMetadata {
    pub name: String,
    pub description: String,
    pub parameters_schema: Value,
    pub is_destructive: bool,
    pub requires_confirmation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_permissions: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aliases: Option<Vec<String>>,
}

impl ToolMetadata {
    pub fn create(name: impl Into<String>, description: impl Into<String>, schema: Value) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            parameters_schema: schema,
            is_destructive: false,
            requires_confirmation: false,
            required_permissions: None,
            category: None,
            aliases: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderTool {
    #[serde(rename = "type", default = "function_kind")]
    pub kind: String,
    pub function: ProviderToolFunction,
}

fn function_kind() -> String {
    "function".into()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderToolFunction {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Clone)]
pub struct ToolExecutionContext {
    pub user_id: String,
    pub project_id: Uuid,
    pub chat_id: Uuid,
    pub tool_call_id: String,
    pub run_context: AgentRunContext,
    pub cancellation: CancellationToken,
    pub execution_timeout: Duration,
    pub tool_state: StateBag,
}

impl ToolExecutionContext {
    pub fn new(
        call: &AgentToolCall,
        run_context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Self {
        Self {
            user_id: run_context.user_id.clone(),
            project_id: run_context.project_id,
            chat_id: run_context.chat_id,
            tool_call_id: call.id.clone(),
            run_context: run_context.clone(),
            cancellation,
            execution_timeout: Duration::from_secs(60),
            tool_state: StateBag::default(),
        }
    }

    pub fn get_state<T: Send + Sync + 'static>(&self, key: &str) -> Option<&T> {
        self.tool_state.get(key)
    }
    pub fn set_state<T: Send + Sync + 'static>(&mut self, key: impl Into<String>, value: T) {
        self.tool_state.set(key, value);
    }
    pub fn argument_string<'a>(&self, args: &'a Value, key: &str) -> Option<&'a str> {
        args.get(key)?.as_str()
    }
    pub fn argument_i64(&self, args: &Value, key: &str) -> Option<i64> {
        args.get(key)?.as_i64()
    }
    pub fn argument_bool(&self, args: &Value, key: &str) -> Option<bool> {
        args.get(key)?.as_bool()
    }
    pub fn argument<T: serde::de::DeserializeOwned>(
        &self,
        args: &Value,
        key: &str,
    ) -> Result<Option<T>> {
        match args.get(key) {
            Some(value) => Ok(Some(serde_json::from_value(value.clone())?)),
            None => Ok(None),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResult {
    pub output: String,
    pub is_error: bool,
    pub error_code: Option<String>,
    pub metadata: Option<Map<String, Value>>,
    pub files_modified: Option<Vec<String>>,
    pub files_read: Option<Vec<String>>,
    pub content_parts: Option<Vec<AgentContentPart>>,
    pub execution_duration_ms: Option<u64>,
    pub tokens_used: Option<u32>,
}

impl ToolResult {
    pub fn success(output: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            ..Self::default()
        }
    }
    pub fn success_with_metadata(output: impl Into<String>, metadata: Map<String, Value>) -> Self {
        Self {
            output: output.into(),
            metadata: Some(metadata),
            ..Self::default()
        }
    }
    pub fn error(output: impl Into<String>, code: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            is_error: true,
            error_code: Some(code.into()),
            ..Self::default()
        }
    }
    pub fn cancelled(reason: impl Into<String>) -> Self {
        Self::error(reason, "CANCELLED")
    }
    pub fn file_operation(
        output: impl Into<String>,
        modified: Vec<String>,
        read: Option<Vec<String>>,
    ) -> Self {
        Self {
            output: output.into(),
            files_modified: Some(modified),
            files_read: read,
            ..Self::default()
        }
    }
    pub fn image(path: impl Into<String>, base64: &str, media_type: &str) -> Self {
        let path = path.into();
        Self {
            output: format!("Image file: {path}"),
            files_read: Some(vec![path.clone()]),
            content_parts: Some(vec![
                AgentContentPart::text(format!("Image file: {path}")),
                AgentContentPart::image_base64(base64, media_type, None),
            ]),
            ..Self::default()
        }
    }

    /// Return a rich multi-part tool result (e.g. rendered PDF pages as images
    /// interleaved with page headers) while keeping `output` as the concise
    /// text summary shown in tool rows and logs.
    pub fn with_content_parts(
        output: impl Into<String>,
        files_read: Option<Vec<String>>,
        content_parts: Vec<AgentContentPart>,
    ) -> Self {
        Self {
            output: output.into(),
            files_read,
            content_parts: Some(content_parts),
            ..Self::default()
        }
    }

    fn to_message(&self, call: &AgentToolCall, model: &str) -> AgentMessage {
        let content = match &self.content_parts {
            Some(parts) => AgentContent::Parts(parts.clone()),
            None => AgentContent::Text(self.output.clone()),
        };
        let mut message = AgentMessage::new("tool", content);
        message.tool_call_id = Some(call.id.clone());
        message.name = Some(call.function.name.clone());
        message.model = (!model.is_empty()).then(|| model.to_owned());
        message.created_at = Utc::now();
        message
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolExecutionRecord {
    pub tool_call_id: String,
    pub tool_name: String,
    pub arguments: String,
    pub result: String,
    pub is_error: bool,
    pub duration_ms: u64,
    pub tokens_used: u32,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Debug, Clone)]
pub struct ToolExecution {
    pub call: AgentToolCall,
    pub result: ToolResult,
    pub message: AgentMessage,
    pub record: ToolExecutionRecord,
}

#[async_trait]
pub trait AgentTool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn parameters_schema(&self) -> Value;
    fn is_destructive(&self) -> bool {
        false
    }
    fn requires_confirmation(&self) -> bool {
        false
    }
    fn timeout(&self) -> Option<Duration> {
        None
    }
    fn is_proxy(&self) -> bool {
        false
    }

    async fn validate_arguments(
        &self,
        _arguments: &Value,
        _cancellation: CancellationToken,
    ) -> Result<bool> {
        Ok(true)
    }
    async fn execute(
        &self,
        arguments: Value,
        context: ToolExecutionContext,
        cancellation: CancellationToken,
    ) -> Result<ToolResult>;

    /// Dynamic tools override this; a static description is used when it returns None.
    async fn dynamic_description(
        &self,
        _context: Option<&AgentRunContext>,
        _cancellation: CancellationToken,
    ) -> Option<String> {
        None
    }
}

/// Marker trait matching the SDK's dynamic-description extension point.
#[async_trait]
pub trait DynamicDescriptionTool: AgentTool {
    async fn get_dynamic_description(
        &self,
        context: Option<&AgentRunContext>,
        cancellation: CancellationToken,
    ) -> String;
}

#[derive(Clone, Default)]
pub struct ToolRegistry {
    tools: Arc<RwLock<BTreeMap<String, Arc<dyn AgentTool>>>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn register(&self, tool: Arc<dyn AgentTool>) {
        self.tools
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .insert(tool.name().to_lowercase(), tool);
    }
    pub fn register_tools(&self, tools: impl IntoIterator<Item = Arc<dyn AgentTool>>) {
        for tool in tools {
            self.register(tool);
        }
    }
    pub fn try_get(&self, name: &str) -> Option<Arc<dyn AgentTool>> {
        self.tools
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(&name.to_lowercase())
            .cloned()
    }
    pub fn get(&self, name: &str) -> Result<Arc<dyn AgentTool>> {
        self.try_get(name).ok_or_else(|| {
            AgentError::new(ErrorKind::ToolNotFound, format!("Tool not found: {name}"))
        })
    }
    pub fn len(&self) -> usize {
        self.tools.read().unwrap_or_else(|p| p.into_inner()).len()
    }
    /// Every registered tool name, lowercased.
    ///
    /// The authoritative set for an opt-out policy: an allowlist computed from
    /// THIS cannot go stale when a new tool is registered, which is exactly how
    /// the old hardcoded lists silently denied new tools.
    pub fn names(&self) -> Vec<String> {
        self.tools
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .keys()
            .cloned()
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn get_all_metadata(&self) -> Vec<ToolMetadata> {
        self.tools
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .map(|tool| metadata_for(tool.as_ref()))
            .collect()
    }
    pub fn get_metadata_for_agent(&self, filter: Option<&BTreeSet<String>>) -> Vec<ToolMetadata> {
        self.tools
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter(|tool| {
                filter.is_none_or(|names| {
                    names
                        .iter()
                        .any(|name| name.eq_ignore_ascii_case(tool.name()))
                })
            })
            .map(|tool| metadata_for(tool.as_ref()))
            .collect()
    }
    pub fn get_available_tools(&self) -> Vec<ToolMetadata> {
        self.get_all_metadata()
    }

    pub fn to_provider_tools(&self, filter: Option<&BTreeSet<String>>) -> Vec<ProviderTool> {
        self.tools
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter(|tool| {
                filter.is_none_or(|names| {
                    names
                        .iter()
                        .any(|name| name.eq_ignore_ascii_case(tool.name()))
                })
            })
            .map(|tool| provider_tool(tool.name(), tool.description(), tool.parameters_schema()))
            .collect()
    }

    pub async fn to_provider_tools_for_context(
        &self,
        context: Option<&AgentRunContext>,
        filter: Option<&BTreeSet<String>>,
        cancellation: &CancellationToken,
    ) -> Vec<ProviderTool> {
        let tools = self
            .tools
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter(|tool| {
                filter.is_none_or(|names| {
                    names
                        .iter()
                        .any(|name| name.eq_ignore_ascii_case(tool.name()))
                })
            })
            .cloned()
            .collect::<Vec<_>>();
        let mut result = Vec::with_capacity(tools.len());
        for tool in tools {
            if cancellation.is_cancelled() {
                break;
            }
            let description = match tool
                .dynamic_description(context, cancellation.clone())
                .await
            {
                Some(description) => description,
                None => tool.description().to_owned(),
            };
            result.push(provider_tool(
                tool.name(),
                &description,
                tool.parameters_schema(),
            ));
        }
        result
    }
}

fn metadata_for(tool: &dyn AgentTool) -> ToolMetadata {
    ToolMetadata {
        name: tool.name().to_owned(),
        description: tool.description().to_owned(),
        parameters_schema: tool.parameters_schema(),
        is_destructive: tool.is_destructive(),
        requires_confirmation: tool.requires_confirmation(),
        required_permissions: None,
        category: None,
        aliases: None,
    }
}

fn provider_tool(name: &str, description: &str, schema: Value) -> ProviderTool {
    ProviderTool {
        kind: function_kind(),
        function: ProviderToolFunction {
            name: name.to_owned(),
            description: description.to_owned(),
            parameters: normalize_schema(schema),
        },
    }
}

/// Collapse JSON-Schema type unions such as `["string","null"]` recursively.
/// Malformed input becomes a visible schema error rather than a silent `{}`.
pub fn normalize_schema(schema: Value) -> Value {
    fn normalize(value: &mut Value) {
        match value {
            Value::Object(object) => {
                if let Some(Value::Array(types)) = object.get_mut("type") {
                    let selected = types
                        .iter()
                        .find(|entry| entry.as_str().is_some_and(|kind| kind != "null"))
                        .cloned();
                    if let Some(selected) = selected {
                        object.insert("type".into(), selected);
                    }
                }
                for child in object.values_mut() {
                    normalize(child);
                }
            }
            Value::Array(items) => {
                for child in items {
                    normalize(child);
                }
            }
            _ => {}
        }
    }
    let mut schema = schema;
    normalize(&mut schema);
    let valid = schema.get("type").is_some()
        || schema.get("properties").is_some()
        || schema.get("$schema").is_some();
    if valid {
        return schema;
    }
    let raw = serde_json::to_string(&schema).unwrap_or_default();
    serde_json::json!({
        "type": "object",
        "properties": {
            "_schema_error": {
                "type": "string",
                "description": format!("This tool's parameters could not be interpreted (invalid JSON Schema). Raw schema: {}", raw.chars().take(400).collect::<String>())
            }
        }
    })
}

#[derive(Clone, Default)]
pub struct ToolOutputTruncator;

impl ToolOutputTruncator {
    pub fn truncate(&self, tool_name: &str, mut result: ToolResult) -> ToolResult {
        use crate::defaults::tool_output as limits;
        if result.is_error || result.output.is_empty() {
            return result;
        }
        let bytes = result.output.len();
        let lines = result.output.lines().count();
        if bytes <= limits::MAX_OUTPUT_BYTES && lines <= limits::MAX_OUTPUT_LINES {
            return result;
        }

        if tool_name.eq_ignore_ascii_case("read_file") {
            result.output = format!(
                "{}\n\n{}",
                truncate_utf8(&result.output, limits::MAX_OUTPUT_BYTES),
                limits::TRUNCATION_HINT
            );
            return result;
        }

        let mut output = String::new();
        let mut truncated = false;
        for (collected, raw) in result.output.split('\n').enumerate() {
            if collected >= limits::MAX_OUTPUT_LINES {
                truncated = true;
                break;
            }
            let line = if raw.chars().count() > limits::MAX_LINE_CHARS {
                format!(
                    "{}{}",
                    raw.chars().take(limits::MAX_LINE_CHARS).collect::<String>(),
                    limits::LINE_TRUNCATION_SUFFIX
                )
            } else {
                raw.to_owned()
            };
            let extra = line.len() + usize::from(collected > 0);
            if output.len() + extra > limits::MAX_OUTPUT_BYTES {
                truncated = true;
                break;
            }
            if collected > 0 {
                output.push('\n');
            }
            output.push_str(&line);
        }
        if truncated {
            result.output = format!("{output}\n\n{}", limits::TRUNCATION_HINT);
        }
        result
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Is this failure worth exactly ONE retry?
///
/// Only timeouts, and only on tools that cannot change anything. A timeout is
/// ambiguous about whether the work happened, so retrying a mutating tool risks
/// applying it twice — a duplicate append, a second delete, a command run twice.
/// Reads and searches are safe to repeat because repeating them changes nothing.
fn should_retry_tool(result: &ToolResult, tool: Option<&dyn AgentTool>) -> bool {
    if !result.is_error || result.error_code.as_deref() != Some("TIMEOUT") {
        return false;
    }
    match tool {
        // Refuse to guess: an unknown tool gets no automatic retry.
        None => false,
        Some(tool) => !tool.is_destructive() && !tool.is_proxy(),
    }
}

#[derive(Clone)]
pub struct ToolExecutor {
    registry: ToolRegistry,
    truncator: ToolOutputTruncator,
}

impl ToolExecutor {
    pub fn new(registry: ToolRegistry) -> Self {
        Self {
            registry,
            truncator: ToolOutputTruncator,
        }
    }
    pub fn registry(&self) -> &ToolRegistry {
        &self.registry
    }
    pub fn get_available_tools(&self) -> Vec<ToolMetadata> {
        self.registry.get_all_metadata()
    }

    pub async fn execute(
        &self,
        name: &str,
        arguments: Value,
        mut context: ToolExecutionContext,
    ) -> Result<ToolResult> {
        let (tool, from_run_tools) = match &context.run_context.run_tools {
            Some(tools) => match tools
                .iter()
                .find(|tool| tool.name().eq_ignore_ascii_case(name))
            {
                Some(tool) => (Some(tool.clone()), true),
                None => (self.registry.try_get(name), false),
            },
            None => (self.registry.try_get(name), false),
        };
        let Some(tool) = tool else {
            let mut available: Vec<String> = self
                .registry
                .names()
                .into_iter()
                .filter(|n| context.run_context.allows_tool(n))
                .collect();
            if let Some(run_tools) = &context.run_context.run_tools {
                for t in run_tools {
                    let lower = t.name().to_lowercase();
                    if !available.contains(&lower) {
                        available.push(lower);
                    }
                }
            }
            let suggestions = suggest_similar_tools(name, &available);
            let msg = if suggestions.is_empty() {
                format!("Unknown tool: {name}")
            } else {
                format!(
                    "Unknown tool: {name}. Did you mean: {}?",
                    suggestions.join(", ")
                )
            };
            return Ok(ToolResult::error(msg, "UNKNOWN_TOOL"));
        };
        if !from_run_tools && !context.run_context.allows_tool(name) {
            return Ok(ToolResult::error(
                format!("Tool '{name}' is not available for this agent."),
                "TOOL_NOT_ALLOWED",
            ));
        }
        if context.cancellation.is_cancelled() {
            return Err(AgentError::cancelled());
        }

        // A MODEL-requested timeout is clamped; a tool's OWN declared default is
        // not. The clamp used to sit outside the fallback, so `SubagentTool`'s
        // deliberate 900s became 600 and a long delegation died at ten minutes —
        // while its comment promised it would not be cut off.
        let requested = context
            .argument_i64(&arguments, "timeout_seconds")
            .filter(|seconds| *seconds > 0)
            .map(|seconds| (seconds as u64).clamp(1, 600));
        let seconds = requested
            .or_else(|| tool.timeout().map(|value| value.as_secs()))
            .unwrap_or(60);
        let timeout = Duration::from_secs(seconds);
        context.execution_timeout = timeout;
        let caller = context.cancellation.clone();
        let tool_cancellation = caller.child_token();
        let work = {
            let tool = tool.clone();
            let context = context.clone();
            let mut arguments = arguments.clone();
            let cancellation = tool_cancellation.clone();
            async move {
                let schema = tool.parameters_schema();
                coerce_arguments_against_schema(&schema, &mut arguments);
                if let Err(reason) =
                    validate_arguments_against_schema(&schema, &arguments)
                {
                    return Ok(ToolResult::error(
                        format!("Invalid arguments for tool '{name}': {reason}"),
                        "INVALID_ARGUMENTS",
                    ));
                }
                if !tool
                    .validate_arguments(&arguments, cancellation.clone())
                    .await?
                {
                    return Ok(ToolResult::error(
                        format!("Invalid arguments for tool: {name}"),
                        "INVALID_ARGUMENTS",
                    ));
                }
                tool.execute(arguments, context, cancellation).await
            }
        };
        let result = tokio::select! {
            _ = caller.cancelled() => Err(AgentError::cancelled()),
            result = tokio::time::timeout(timeout, work) => match result {
                Ok(Ok(result)) => Ok(result),
                Ok(Err(error)) if error.kind == ErrorKind::Cancelled && caller.is_cancelled() => Err(error),
                Ok(Err(error)) => Ok(ToolResult::error(error.message, "EXECUTION_ERROR")),
                Err(_) => Ok(ToolResult::error(format!("Tool execution timed out after {seconds}s"), "TIMEOUT")),
            }
        }?;
        // Route on the code, not just the text: a TIMEOUT on a READ-ONLY tool is
        // worth one retry (a slow disk, not a bad request), while a TIMEOUT on a
        // destructive tool is NOT — the side effect may already have landed, and
        // retrying `rm`, a write, or a shell command can double-apply it. That
        // asymmetry is the whole reason the codes exist.
        let mut result = result;
        if should_retry_tool(&result, Some(&*tool)) {
            let retry_work = {
                let tool = tool.clone();
                let context = context.clone();
                let arguments = arguments.clone();
                let cancellation = tool_cancellation.clone();
                async move { tool.execute(arguments, context, cancellation).await }
            };
            if let Ok(Ok(second)) = tokio::time::timeout(timeout, retry_work).await {
                // Report the retry honestly: a silent second attempt hides a
                // reliability problem instead of surfacing it.
                let mut text = second.output;
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str("[note: the first attempt timed out; this result is from a single retry]");
                result = ToolResult {
                    output: text,
                    ..second
                };
            }
        }
        Ok(self.truncator.truncate(name, result))
    }

    /// Execute independent tools concurrently while retaining declaration order.
    /// Destructive and proxy tools run sequentially at batch boundaries.
    pub async fn execute_calls(
        &self,
        calls: &[AgentToolCall],
        context: &AgentRunContext,
        cancellation: &CancellationToken,
    ) -> Result<Vec<ToolExecution>> {
        self.execute_calls_streaming(calls, context, cancellation, None)
            .await
    }

    /// Execute a batch of tool calls while streaming each `ToolExecution` on
    /// `on_complete` the moment it finishes (instead of waiting for the slowest
    /// tool in the batch). The returned `Vec<ToolExecution>` always preserves
    /// the original `calls` index order for strict provider message pairing.
    pub async fn execute_calls_streaming(
        &self,
        calls: &[AgentToolCall],
        context: &AgentRunContext,
        cancellation: &CancellationToken,
        on_complete: Option<tokio::sync::mpsc::UnboundedSender<ToolExecution>>,
    ) -> Result<Vec<ToolExecution>> {
        let mut completed = Vec::with_capacity(calls.len());
        let mut index = 0;
        while index < calls.len() {
            if cancellation.is_cancelled() {
                return Err(AgentError::cancelled());
            }
            let resolve_tool = |name: &str| {
                context
                    .run_tools
                    .as_ref()
                    .and_then(|tools| {
                        tools
                            .iter()
                            .find(|tool| tool.name().eq_ignore_ascii_case(name))
                            .cloned()
                    })
                    .or_else(|| self.registry.try_get(name))
            };
            let call = &calls[index];
            let tool = resolve_tool(&call.function.name);
            let is_readonly_parallel = tool
                .as_ref()
                .is_some_and(|tool| !tool.is_destructive() && !tool.is_proxy());
            let extract_file_path = |c: &AgentToolCall| -> Option<String> {
                if !matches!(c.function.name.as_str(), "edit_file" | "write_file") {
                    return None;
                }
                serde_json::from_str::<Value>(&c.function.arguments)
                    .ok()
                    .and_then(|v| v.get("path").and_then(Value::as_str).map(|s| s.trim().to_owned()))
                    .filter(|s| !s.is_empty())
            };
            let is_subagent = call.function.name == "subagent";

            let parallel_end = if is_readonly_parallel {
                let mut end = index + 1;
                while end < calls.len() {
                    let next = &calls[end];
                    let next_tool = resolve_tool(&next.function.name);
                    if !next_tool
                        .as_ref()
                        .is_some_and(|tool| !tool.is_destructive() && !tool.is_proxy())
                    {
                        break;
                    }
                    end += 1;
                }
                Some(end)
            } else if let Some(first_path) = extract_file_path(call) {
                // Allow parallel `edit_file` / `write_file` across DISTINCT file paths.
                let mut seen_paths = std::collections::HashSet::from([first_path]);
                let mut end = index + 1;
                while end < calls.len() {
                    let Some(next_path) = extract_file_path(&calls[end]) else {
                        break;
                    };
                    if !seen_paths.insert(next_path) {
                        break;
                    }
                    end += 1;
                }
                Some(end)
            } else if is_subagent {
                // Allow multiple independent `subagent` delegations in parallel.
                let mut end = index + 1;
                while end < calls.len() && calls[end].function.name == "subagent" {
                    end += 1;
                }
                Some(end)
            } else {
                None
            };

            if let Some(end) = parallel_end {
                let slice = &calls[index..end];
                let mut ordered: Vec<Option<ToolExecution>> =
                    (0..slice.len()).map(|_| None).collect();
                let mut futs = FuturesUnordered::new();
                for (offset, item) in slice.iter().enumerate() {
                    let fut = self.execute_one(item, context, cancellation.clone());
                    futs.push(async move { (offset, fut.await) });
                }
                while let Some((offset, res)) = futs.next().await {
                    let execution = res?;
                    if let Some(tx) = &on_complete {
                        let _ = tx.send(execution.clone());
                    }
                    ordered[offset] = Some(execution);
                }
                for slot in ordered {
                    if let Some(execution) = slot {
                        completed.push(execution);
                    }
                }
                index = end;
            } else {
                let execution = self
                    .execute_one(call, context, cancellation.clone())
                    .await?;
                if let Some(tx) = &on_complete {
                    let _ = tx.send(execution.clone());
                }
                completed.push(execution);
                index += 1;
            }
        }
        Ok(completed)
    }

    async fn execute_one(
        &self,
        call: &AgentToolCall,
        context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<ToolExecution> {
        let started = Instant::now();
        let parsed = if call.function.arguments.trim().is_empty() {
            Ok(serde_json::json!({}))
        } else {
            serde_json::from_str::<Value>(&call.function.arguments)
        };
        let result = match parsed {
            Ok(arguments) => {
                let tool_context = ToolExecutionContext::new(call, context, cancellation);
                self.execute(&call.function.name, arguments, tool_context)
                    .await?
            }
            Err(parse_err) => {
                let preview: String = call.function.arguments.chars().take(240).collect();
                ToolResult::error(
                    format!(
                        "Malformed JSON arguments for tool '{}': {parse_err}. Re-emit valid JSON matching the tool's parameter schema. Received: {preview}",
                        call.function.name
                    ),
                    "INVALID_JSON_ARGUMENTS",
                )
            }
        };
        let duration_ms = started.elapsed().as_millis() as u64;
        let record = ToolExecutionRecord {
            tool_call_id: call.id.clone(),
            tool_name: call.function.name.clone(),
            arguments: call.function.arguments.clone(),
            result: result.output.clone(),
            is_error: result.is_error,
            duration_ms,
            tokens_used: result.tokens_used.unwrap_or(0),
            metadata: result.metadata.clone(),
        };
        let message = result.to_message(call, &context.model);
        Ok(ToolExecution {
            call: call.clone(),
            result,
            message,
            record,
        })
    }
}

/// Validate tool call arguments against the tool's declared JSON Schema
/// (`type`, `required`, and top-level `properties` types).
///
/// Returns an actionable error string naming missing required fields, casing
/// mismatches (e.g. `oldText` vs `old_text`), or type mismatches so the model
/// fixes the call in one turn instead of guessing.
/// Unwrap double-encoded JSON strings when a tool parameter schema expects an
/// `array` or `object` (a common quirk in open-weight and local models calling
/// nested tools like `question` or `todo_write`). Leaves genuinely invalid
/// strings untouched so `validate_arguments_against_schema` still rejects them.
pub fn coerce_arguments_against_schema(schema: &Value, value: &mut Value) {
    let Some(schema_obj) = schema.as_object() else {
        return;
    };
    if let Value::String(raw) = value {
        let trimmed = raw.trim();
        let expected = schema_obj.get("type");
        let wants_array = expected.is_some_and(|t| schema_allows_type(t, "array"));
        let wants_object = expected.is_some_and(|t| schema_allows_type(t, "object"));
        let wants_integer = expected.is_some_and(|t| schema_allows_type(t, "integer"));
        let wants_number = expected.is_some_and(|t| schema_allows_type(t, "number"));
        let wants_boolean = expected.is_some_and(|t| schema_allows_type(t, "boolean"));
        let wants_string = expected.is_some_and(|t| schema_allows_type(t, "string"));
        if !wants_string {
            if wants_array && trimmed.starts_with('[') && trimmed.ends_with(']') {
                if let Ok(parsed @ Value::Array(_)) = serde_json::from_str::<Value>(trimmed) {
                    *value = parsed;
                }
            } else if wants_object && trimmed.starts_with('{') && trimmed.ends_with('}') {
                if let Ok(parsed @ Value::Object(_)) = serde_json::from_str::<Value>(trimmed) {
                    *value = parsed;
                }
            } else if wants_integer {
                if let Ok(n) = trimmed.parse::<i64>() {
                    *value = Value::Number(n.into());
                }
            } else if wants_number {
                if let Ok(f) = trimmed.parse::<f64>() {
                    if let Some(n) = serde_json::Number::from_f64(f) {
                        *value = Value::Number(n);
                    }
                }
            } else if wants_boolean {
                if trimmed.eq_ignore_ascii_case("true") {
                    *value = Value::Bool(true);
                } else if trimmed.eq_ignore_ascii_case("false") {
                    *value = Value::Bool(false);
                }
            }
        }
    }
    match value {
        Value::Object(map) => {
            if let Some(props) = schema_obj.get("properties").and_then(Value::as_object) {
                for (key, prop_schema) in props {
                    if let Some(entry) = map.get_mut(key) {
                        coerce_arguments_against_schema(prop_schema, entry);
                    }
                }
            }
        }
        Value::Array(items) => {
            if let Some(item_schema) = schema_obj.get("items") {
                for item in items {
                    coerce_arguments_against_schema(item_schema, item);
                }
            }
        }
        _ => {}
    }
}

fn schema_allows_type(expected: &Value, target: &str) -> bool {
    match expected {
        Value::String(s) => s == target,
        Value::Array(items) => items.iter().filter_map(Value::as_str).any(|s| s == target),
        _ => false,
    }
}

pub fn validate_arguments_against_schema(
    schema: &Value,
    arguments: &Value,
) -> std::result::Result<(), String> {
    let Some(schema_obj) = schema.as_object() else {
        return Ok(());
    };
    let expects_object = schema_obj
        .get("type")
        .and_then(Value::as_str)
        .is_none_or(|t| t == "object");
    if !expects_object {
        return Ok(());
    }
    let Some(args_obj) = arguments.as_object() else {
        return Err(format!(
            "expected a JSON object of parameters, received {}",
            json_type_name(arguments)
        ));
    };

    let required: Vec<&str> = schema_obj
        .get("required")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();

    let mut problems = Vec::new();
    for req in &required {
        match args_obj.get(*req) {
            None | Some(Value::Null) => {
                // Check if the model supplied a differently-cased variant (e.g. oldText vs old_text).
                let norm_req = normalize_key_name(req);
                let alias = args_obj
                    .keys()
                    .find(|k| normalize_key_name(k) == norm_req);
                if let Some(got) = alias {
                    problems.push(format!(
                        "missing required parameter '{req}' (you passed '{got}'; rename it to '{req}')"
                    ));
                } else {
                    problems.push(format!("missing required parameter '{req}'"));
                }
            }
            Some(_) => {}
        }
    }

    if let Some(props) = schema_obj.get("properties").and_then(Value::as_object) {
        for (key, value) in args_obj {
            let Some(prop_schema) = props.get(key).and_then(Value::as_object) else {
                continue;
            };
            // Allow explicit null for non-required optional parameters.
            if value.is_null() && !required.iter().any(|r| r == key) {
                continue;
            }
            let Some(expected_type) = prop_schema.get("type") else {
                continue;
            };
            if !value_matches_schema_type(value, expected_type) {
                problems.push(format!(
                    "parameter '{key}' expected {}, got {}",
                    format_expected_type(expected_type),
                    json_type_name(value)
                ));
            }
        }
    }

    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("; "))
    }
}

fn normalize_key_name(key: &str) -> String {
    key.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn format_expected_type(expected: &Value) -> String {
    match expected {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("|"),
        _ => "valid value".into(),
    }
}

fn value_matches_single_type(value: &Value, expected: &str) -> bool {
    match expected {
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "number" => value.is_number(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "null" => value.is_null(),
        _ => true,
    }
}

fn value_matches_schema_type(value: &Value, expected: &Value) -> bool {
    match expected {
        Value::String(s) => value_matches_single_type(value, s),
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .any(|s| value_matches_single_type(value, s)),
        _ => true,
    }
}

/// Suggest up to 3 closest registered tool names when a model hallucinates a
/// tool name (e.g. `edit` -> `edit_file`, `run_command` -> `bash`).
pub fn suggest_similar_tools(requested: &str, available: &[String]) -> Vec<String> {
    let req = requested.trim().to_lowercase();
    if req.is_empty() || available.is_empty() {
        return Vec::new();
    }
    let req_norm = normalize_key_name(&req);
    let mut scored: Vec<(usize, &String)> = available
        .iter()
        .filter_map(|cand| {
            let cand_lower = cand.to_lowercase();
            let cand_norm = normalize_key_name(&cand_lower);
            if cand_lower.contains(&req) || req.contains(&cand_lower) || cand_norm.contains(&req_norm) {
                return Some((0, cand));
            }
            let dist = levenshtein(&req, &cand_lower);
            let max_dist = (req.len().max(cand_lower.len()) / 2).clamp(2, 4);
            if dist <= max_dist {
                Some((dist, cand))
            } else {
                None
            }
        })
        .collect();
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
    scored.into_iter().take(3).map(|(_, s)| s.clone()).collect()
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0; b_chars.len() + 1];
    for (i, ca) in a.chars().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b_chars.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1)
                .min(curr[j] + 1)
                .min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_chars.len()]
}

// ------------------------------------------------------------------ frontend proxies

pub type EmitSseEvent = Arc<dyn Fn(String, Value) -> BoxFuture<'static, Result<()>> + Send + Sync>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolRequestResult {
    pub success: bool,
    pub result: Option<String>,
    pub error: Option<String>,
    pub timed_out: bool,
    pub cancelled: bool,
}

impl ToolRequestResult {
    pub fn ok(result: impl Into<String>) -> Self {
        Self {
            success: true,
            result: Some(result.into()),
            ..Self::default()
        }
    }
    pub fn fail(error: impl Into<String>) -> Self {
        Self {
            error: Some(error.into()),
            ..Self::default()
        }
    }
    pub fn timeout() -> Self {
        Self {
            timed_out: true,
            error: Some("Request timed out".into()),
            ..Self::default()
        }
    }
    pub fn cancel() -> Self {
        Self {
            cancelled: true,
            error: Some("Request cancelled".into()),
            ..Self::default()
        }
    }
}

#[derive(Clone, Default)]
pub struct ToolRequestRegistry {
    entries: Arc<RwLock<HashMap<String, PendingRequest>>>,
}

struct PendingRequest {
    user_id: String,
    sender: Option<oneshot::Sender<ToolRequestResult>>,
}

impl ToolRequestRegistry {
    pub const MAX_RESULT_SIZE_BYTES: usize = 1_000_000;
    pub fn new() -> Self {
        Self::default()
    }

    /// Registration happens synchronously, before the returned future is awaited,
    /// so the caller can emit `tool_request` without losing an immediate answer.
    pub fn wait(
        &self,
        request_id: &str,
        user_id: &str,
        timeout: Duration,
        cancellation: CancellationToken,
    ) -> BoxFuture<'static, ToolRequestResult> {
        let (sender, receiver) = oneshot::channel();
        self.entries
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .insert(
                request_id.to_owned(),
                PendingRequest {
                    user_id: user_id.to_owned(),
                    sender: Some(sender),
                },
            );
        let entries = self.entries.clone();
        let request_id = request_id.to_owned();
        Box::pin(async move {
            let result = tokio::select! {
                _ = cancellation.cancelled() => ToolRequestResult::cancel(),
                _ = tokio::time::sleep(timeout) => ToolRequestResult::timeout(),
                result = receiver => result.unwrap_or_else(|_| ToolRequestResult::fail("Request channel closed unexpectedly")),
            };
            entries
                .write()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&request_id);
            result
        })
    }

    pub fn set_result(&self, request_id: &str, result: &str) -> (bool, Option<String>) {
        let result = if result.len() > Self::MAX_RESULT_SIZE_BYTES {
            format!(
                "{}\n... [truncated]",
                truncate_utf8(result, Self::MAX_RESULT_SIZE_BYTES)
            )
        } else {
            result.to_owned()
        };
        self.complete(request_id, ToolRequestResult::ok(result))
    }

    pub fn set_error(&self, request_id: &str, error: &str) -> (bool, Option<String>) {
        self.complete(request_id, ToolRequestResult::fail(error))
    }

    fn complete(&self, request_id: &str, result: ToolRequestResult) -> (bool, Option<String>) {
        let mut entries = self.entries.write().unwrap_or_else(|p| p.into_inner());
        let Some(entry) = entries.get_mut(request_id) else {
            return (false, None);
        };
        let owner = Some(entry.user_id.clone());
        match entry.sender.take() {
            Some(sender) => (sender.send(result).is_ok(), owner),
            None => (false, owner),
        }
    }

    pub fn is_pending(&self, request_id: &str, user_id: Option<&str>) -> bool {
        self.entries
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(request_id)
            .is_some_and(|entry| user_id.is_none_or(|id| id == entry.user_id))
    }

    pub fn owner_of(&self, request_id: &str) -> Option<String> {
        self.entries
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(request_id)
            .map(|entry| entry.user_id.clone())
    }
}

/// Shared ProxyToolBase behavior. A host tool implements `AgentTool` with
/// `is_proxy() == true` and delegates execution here.
pub async fn execute_proxy_tool(
    name: &str,
    arguments: Value,
    context: &ToolExecutionContext,
    timeout: Duration,
    cancellation: CancellationToken,
) -> ToolResult {
    let Some(emit) = context
        .run_context
        .state
        .get::<EmitSseEvent>("EmitSSEEvent")
        .cloned()
    else {
        return ToolResult::error("Proxy tools require a streaming connection. This tool cannot be used in non-streaming mode.", "PROXY_UNAVAILABLE");
    };
    let Some(registry) = context
        .run_context
        .state
        .get::<ToolRequestRegistry>("ToolRequestRegistry")
        .cloned()
    else {
        return ToolResult::error(
            "Proxy tools require a tool request registry.",
            "PROXY_UNAVAILABLE",
        );
    };
    let request_id = Uuid::new_v4().simple().to_string();
    let waiter = registry.wait(&request_id, &context.user_id, timeout, cancellation.clone());
    if let Err(error) = emit(
        "tool_request".into(),
        serde_json::json!({"requestId": request_id, "tool": name, "args": arguments}),
    )
    .await
    {
        return ToolResult::error(error.message, "PROXY_EMIT_FAILED");
    }
    let keepalive = {
        let emit = emit.clone();
        async move {
            loop {
                tokio::time::sleep(Duration::from_secs(10)).await;
                if emit(
                    "ping".into(),
                    serde_json::json!({"ts": Utc::now().timestamp_millis()}),
                )
                .await
                .is_err()
                {
                    break;
                }
            }
        }
    };
    let result = tokio::select! {
        result = waiter => result,
        _ = keepalive => ToolRequestResult::fail("Streaming connection closed"),
    };
    if result.success {
        ToolResult::success(result.result.unwrap_or_default())
    } else if result.timed_out {
        ToolResult::error(
            format!(
                "Tool '{name}' timed out after {}s waiting for frontend execution.",
                timeout.as_secs()
            ),
            "TIMEOUT",
        )
    } else if result.cancelled {
        ToolResult::cancelled(format!(
            "Tool '{name}' was cancelled (client disconnected)."
        ))
    } else {
        ToolResult::error(
            result
                .error
                .unwrap_or_else(|| format!("Tool '{name}' failed with unknown error.")),
            "PROXY_ERROR",
        )
    }
}

#[cfg(test)]
mod retry_routing_tests {
    use super::*;

    struct Probe {
        destructive: bool,
        proxy: bool,
    }

    #[async_trait::async_trait]
    impl AgentTool for Probe {
        fn name(&self) -> &str {
            "probe"
        }
        fn description(&self) -> &str {
            "test probe"
        }
        fn parameters_schema(&self) -> Value {
            serde_json::json!({"type":"object"})
        }
        fn is_destructive(&self) -> bool {
            self.destructive
        }
        fn is_proxy(&self) -> bool {
            self.proxy
        }
        async fn execute(
            &self,
            _arguments: Value,
            _context: ToolExecutionContext,
            _cancellation: CancellationToken,
        ) -> Result<ToolResult> {
            Ok(ToolResult::success("ran"))
        }
    }

    fn timeout_result() -> ToolResult {
        ToolResult::error("Tool execution timed out after 60s", "TIMEOUT")
    }

    /// A timed-out READ is worth one retry.
    #[test]
    fn a_timed_out_read_is_retried() {
        let probe = Probe { destructive: false, proxy: false };
        assert!(should_retry_tool(&timeout_result(), Some(&probe)));
    }

    /// A timed-out WRITE is NOT retried, and that asymmetry is the whole point.
    ///
    /// A timeout says nothing about whether the work happened. Retrying `rm`, a
    /// file write, or a shell command can apply the side effect twice, which is
    /// strictly worse than reporting the timeout once.
    #[test]
    fn a_timed_out_mutation_is_never_retried() {
        let write = Probe { destructive: true, proxy: false };
        assert!(
            !should_retry_tool(&timeout_result(), Some(&write)),
            "a destructive tool must never be retried after a timeout"
        );

        let proxy = Probe { destructive: false, proxy: true };
        assert!(!should_retry_tool(&timeout_result(), Some(&proxy)));
    }

    /// Only TIMEOUT is retryable; other codes are the model's to act on.
    #[test]
    fn other_error_codes_are_not_retried() {
        let probe = Probe { destructive: false, proxy: false };
        for code in ["INVALID_ARGS", "FS_STALE_VERSION", "FS_NOT_OBSERVED", "EXECUTION_ERROR"] {
            let result = ToolResult::error("nope", code);
            assert!(
                !should_retry_tool(&result, Some(&probe)),
                "{code} must not be silently retried"
            );
        }
        // A success is never retried either.
        assert!(!should_retry_tool(&ToolResult::success("fine"), Some(&probe)));
    }

    /// An unknown tool gets no automatic retry: refuse to guess.
    #[test]
    fn an_unknown_tool_is_not_retried() {
        assert!(!should_retry_tool(&timeout_result(), None));
    }
}

#[cfg(test)]
mod timeout_budget_tests {
    use super::{AgentTool, ToolExecutionContext, ToolRegistry, ToolExecutor};
    use crate::context::AgentRunContext;
    use crate::message::AgentToolCall;
    use crate::CancellationToken;
    use serde_json::{json, Value};
    use std::time::{Duration, Instant};

    /// Records how long it was allowed to run, then finishes immediately.
    struct Slow {
        declared: Option<u64>,
        seen: std::sync::Arc<std::sync::Mutex<Option<Duration>>>,
    }

    #[async_trait::async_trait]
    impl AgentTool for Slow {
        fn name(&self) -> &str { "slow" }
        fn description(&self) -> &str { "records its budget" }
        fn parameters_schema(&self) -> Value {
            json!({"type":"object","properties":{"timeout_seconds":{"type":"integer"}}})
        }
        fn timeout(&self) -> Option<Duration> {
            self.declared.map(Duration::from_secs)
        }
        async fn execute(
            &self,
            _arguments: Value,
            context: ToolExecutionContext,
            _cancellation: CancellationToken,
        ) -> crate::error::Result<crate::tools::ToolResult> {
            *self.seen.lock().unwrap() = Some(context.execution_timeout);
            Ok(crate::tools::ToolResult::success("ok"))
        }
    }

    async fn budget(declared: Option<u64>, args: Value) -> Duration {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(None));
        let registry = ToolRegistry::new();
        registry.register(std::sync::Arc::new(Slow { declared, seen: seen.clone() }));
        let executor = ToolExecutor::new(registry.clone());
        let context = AgentRunContext::default();
        let call = AgentToolCall::new("c1", 0, "slow", args.to_string());
        executor
            .execute_calls(&[call], &context, &CancellationToken::new())
            .await
            .expect("call runs");
        // Clone out before the guard's temporary is dropped: returning the
        // borrow would outlive `seen` itself.
        let value = *seen.lock().unwrap();
        value.expect("the tool recorded its budget")
    }

    /// A tool's OWN declared timeout must survive.
    ///
    /// The clamp sat outside the fallback, so `SubagentTool`'s deliberate 900s
    /// was silently cut to 600 and a long delegation died at ten minutes while
    /// its own comment promised otherwise.
    #[tokio::test]
    async fn a_declared_timeout_is_not_clamped() {
        assert_eq!(budget(Some(900), json!({})).await, Duration::from_secs(900));
    }

    /// A MODEL-requested timeout is clamped to the documented range.
    #[tokio::test]
    async fn a_requested_timeout_is_clamped() {
        assert_eq!(budget(Some(900), json!({"timeout_seconds": 5000})).await, Duration::from_secs(600));
        assert_eq!(budget(None, json!({"timeout_seconds": 0})).await, Duration::from_secs(60));
    }

    /// A request overrides the declaration in the allowed range.
    #[tokio::test]
    async fn a_request_overrides_within_range() {
        assert_eq!(budget(Some(900), json!({"timeout_seconds": 120})).await, Duration::from_secs(120));
    }

    /// The declared budget is what the executor actually waits for: a tool that
    /// runs past it must be cut off, or the number is decorative.
    #[tokio::test]
    async fn the_declared_budget_is_enforced() {
        struct Sleeper;
        #[async_trait::async_trait]
        impl AgentTool for Sleeper {
            fn name(&self) -> &str { "sleeper" }
            fn description(&self) -> &str { "sleeps past its budget" }
            fn parameters_schema(&self) -> Value { json!({"type":"object"}) }
            fn timeout(&self) -> Option<Duration> { Some(Duration::from_millis(50)) }
            async fn execute(
                &self,
                _a: Value,
                _c: ToolExecutionContext,
                _x: CancellationToken,
            ) -> crate::error::Result<crate::tools::ToolResult> {
                tokio::time::sleep(Duration::from_secs(30)).await;
                Ok(crate::tools::ToolResult::success("never"))
            }
        }
        let registry = ToolRegistry::new();
        registry.register(std::sync::Arc::new(Sleeper));
        let executor = ToolExecutor::new(registry.clone());
        let call = AgentToolCall::new("c2", 0, "sleeper", "{}");
        let started = Instant::now();
        let result = executor
            .execute_calls(&[call], &AgentRunContext::default(), &CancellationToken::new())
            .await
            .expect("call returns a result");
        let elapsed = started.elapsed();
        assert!(elapsed < Duration::from_secs(5), "must be cut off, took {elapsed:?}");
        assert!(result[0].result.is_error, "a timeout is reported as an error");
        assert_eq!(result[0].result.error_code.as_deref(), Some("TIMEOUT"));
    }

    #[tokio::test]
    async fn malformed_json_arguments_return_error_to_model_without_executing_tool() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct CountingTool(std::sync::Arc<AtomicUsize>);
        #[async_trait::async_trait]
        impl AgentTool for CountingTool {
            fn name(&self) -> &str { "write_file" }
            fn description(&self) -> &str { "writes a file" }
            fn parameters_schema(&self) -> Value { json!({"type":"object"}) }
            async fn execute(
                &self,
                _a: Value,
                _c: ToolExecutionContext,
                _x: CancellationToken,
            ) -> crate::error::Result<crate::tools::ToolResult> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(crate::tools::ToolResult::success("ok"))
            }
        }
        let invocations = std::sync::Arc::new(AtomicUsize::new(0));
        let registry = ToolRegistry::new();
        registry.register(std::sync::Arc::new(CountingTool(invocations.clone())));
        let executor = ToolExecutor::new(registry);
        let call = AgentToolCall::new("c-bad", 0, "write_file", "{\"path\": \"index.html\", \"content\": \"unterminated");
        let executions = executor
            .execute_calls(&[call], &AgentRunContext::default(), &CancellationToken::new())
            .await
            .expect("malformed JSON must return a tool error message, not abort the loop");
        assert_eq!(invocations.load(Ordering::SeqCst), 0, "tool must not be executed with silent empty args");
        assert!(executions[0].result.is_error);
        assert_eq!(executions[0].result.error_code.as_deref(), Some("INVALID_JSON_ARGUMENTS"));
        assert!(executions[0].result.output.contains("Malformed JSON arguments"));
        assert_eq!(executions[0].message.role, "tool");
        assert_eq!(executions[0].message.tool_call_id.as_deref(), Some("c-bad"));
    }

    #[tokio::test]
    async fn schema_validation_and_unknown_tool_suggestions_guide_model_recovery() {
        struct StrictEditTool;
        #[async_trait::async_trait]
        impl AgentTool for StrictEditTool {
            fn name(&self) -> &str { "edit_file" }
            fn description(&self) -> &str { "edits a file" }
            fn parameters_schema(&self) -> Value {
                json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "old_text": { "type": "string" },
                        "new_text": { "type": "string" },
                        "line": { "type": "integer" }
                    },
                    "required": ["path", "old_text", "new_text"]
                })
            }
            async fn execute(
                &self,
                _a: Value,
                _c: ToolExecutionContext,
                _x: CancellationToken,
            ) -> crate::error::Result<crate::tools::ToolResult> {
                Ok(crate::tools::ToolResult::success("edited"))
            }
        }

        let registry = ToolRegistry::new();
        registry.register(std::sync::Arc::new(StrictEditTool));
        let executor = ToolExecutor::new(registry);

        // 1. Casing mismatch (`oldText` instead of `old_text`) gets an exact rename hint.
        let bad_case = AgentToolCall::new(
            "c1",
            0,
            "edit_file",
            r#"{"path":"a.rs","oldText":"foo","new_text":"bar"}"#,
        );
        let res = executor
            .execute_calls(&[bad_case], &AgentRunContext::default(), &CancellationToken::new())
            .await
            .unwrap();
        assert!(res[0].result.is_error);
        assert_eq!(res[0].result.error_code.as_deref(), Some("INVALID_ARGUMENTS"));
        assert!(res[0].result.output.contains("rename it to 'old_text'"), "{}", res[0].result.output);

        // 2. Wrong JSON type (`line: "ten"` instead of integer) is rejected before execution.
        let bad_type = AgentToolCall::new(
            "c2",
            0,
            "edit_file",
            r#"{"path":"a.rs","old_text":"foo","new_text":"bar","line":"ten"}"#,
        );
        let res = executor
            .execute_calls(&[bad_type], &AgentRunContext::default(), &CancellationToken::new())
            .await
            .unwrap();
        assert!(res[0].result.is_error);
        assert_eq!(res[0].result.error_code.as_deref(), Some("INVALID_ARGUMENTS"));
        assert!(res[0].result.output.contains("expected integer"), "{}", res[0].result.output);

        // 3. Unknown tool name suggests the closest registered tool.
        let unknown = AgentToolCall::new("c3", 0, "edit", r#"{}"#);
        let res = executor
            .execute_calls(&[unknown], &AgentRunContext::default(), &CancellationToken::new())
            .await
            .unwrap();
        assert!(res[0].result.is_error);
        assert_eq!(res[0].result.error_code.as_deref(), Some("UNKNOWN_TOOL"));
        assert!(res[0].result.output.contains("Did you mean: edit_file"), "{}", res[0].result.output);
    }

    #[test]
    fn coerces_double_encoded_json_arrays_and_objects_for_question_tool() {
        let schema = json!({
            "type": "object",
            "properties": {
                "questions": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "question": { "type": "string" },
                            "options": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": { "label": { "type": "string" } }
                                }
                            }
                        },
                        "required": ["question", "options"]
                    }
                }
            },
            "required": ["questions"]
        });

        let mut args = json!({
            "questions": r#"[{"question":"What's the site for?","options":"[{\"label\":\"Portfolio\"},{\"label\":\"SaaS\"}]"}]"#
        });
        super::coerce_arguments_against_schema(&schema, &mut args);
        assert!(super::validate_arguments_against_schema(&schema, &args).is_ok());
        assert_eq!(args["questions"][0]["options"][0]["label"], "Portfolio");

        // Invalid non-JSON string must remain rejected.
        let mut bad = json!({ "questions": "not-json" });
        super::coerce_arguments_against_schema(&schema, &mut bad);
        assert!(super::validate_arguments_against_schema(&schema, &bad).is_err());
    }

    #[test]
    fn coerces_stringified_integer_number_and_boolean_scalars() {
        let schema = json!({
            "type": "object",
            "properties": {
                "limit": { "type": "integer" },
                "temperature": { "type": "number" },
                "timeline": { "type": "boolean" },
                "path": { "type": "string" }
            },
            "required": ["limit", "timeline", "path"]
        });

        let mut args = json!({
            "limit": "80",
            "temperature": "0.65",
            "timeline": "true",
            "path": "index.html"
        });
        super::coerce_arguments_against_schema(&schema, &mut args);
        assert!(super::validate_arguments_against_schema(&schema, &args).is_ok());
        assert_eq!(args["limit"], 80);
        assert_eq!(args["temperature"], 0.65);
        assert_eq!(args["timeline"], true);
        assert_eq!(args["path"], "index.html");

        // Non-numeric strings for integer fields must still fail validation.
        let mut bad = json!({ "limit": "eighty", "timeline": "maybe", "path": "index.html" });
        super::coerce_arguments_against_schema(&schema, &mut bad);
        assert!(super::validate_arguments_against_schema(&schema, &bad).is_err());
    }

    struct DelayedReadTool {
        name: &'static str,
        delay_ms: u64,
    }

    #[async_trait::async_trait]
    impl AgentTool for DelayedReadTool {
        fn name(&self) -> &str {
            self.name
        }
        fn description(&self) -> &str {
            "test delayed read-only tool"
        }
        fn parameters_schema(&self) -> Value {
            json!({ "type": "object", "properties": {} })
        }
        fn is_destructive(&self) -> bool {
            false
        }
        async fn execute(
            &self,
            _arguments: Value,
            _context: ToolExecutionContext,
            _cancellation: CancellationToken,
        ) -> crate::Result<super::ToolResult> {
            tokio::time::sleep(Duration::from_millis(self.delay_ms)).await;
            Ok(super::ToolResult::success(self.name))
        }
    }

    #[tokio::test]
    async fn execute_calls_streaming_emits_fast_tool_first_while_preserving_order() {
        let registry = ToolRegistry::new();
        registry.register(std::sync::Arc::new(DelayedReadTool {
            name: "slow_read",
            delay_ms: 80,
        }));
        registry.register(std::sync::Arc::new(DelayedReadTool {
            name: "fast_read",
            delay_ms: 5,
        }));
        let executor = ToolExecutor::new(registry);
        let calls = vec![
            AgentToolCall::new("call-slow", 0, "slow_read", "{}"),
            AgentToolCall::new("call-fast", 1, "fast_read", "{}"),
        ];
        let ctx = AgentRunContext::default();
        let cancel = CancellationToken::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

        let ordered = executor
            .execute_calls_streaming(&calls, &ctx, &cancel, Some(tx))
            .await
            .unwrap();

        let mut streamed_ids = Vec::new();
        while let Ok(item) = rx.try_recv() {
            streamed_ids.push(item.call.id);
        }
        assert_eq!(streamed_ids, vec!["call-fast", "call-slow"]);
        assert_eq!(
            ordered.iter().map(|e| e.call.id.as_str()).collect::<Vec<_>>(),
            vec!["call-slow", "call-fast"]
        );
    }
}

