//! Tool contracts, schema projection, bounded execution and frontend proxies.

use crate::context::{AgentRunContext, StateBag};
use crate::error::{AgentError, ErrorKind, Result};
use crate::message::{AgentContent, AgentContentPart, AgentMessage, AgentToolCall};
use crate::CancellationToken;
use async_trait::async_trait;
use chrono::Utc;
use futures::future::{join_all, BoxFuture};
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
            return Ok(ToolResult::error(
                format!("Unknown tool: {name}"),
                "UNKNOWN_TOOL",
            ));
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

        let requested = context
            .argument_i64(&arguments, "timeout_seconds")
            .filter(|seconds| *seconds > 0)
            .map(|seconds| seconds as u64);
        let seconds = requested
            .unwrap_or_else(|| tool.timeout().map(|value| value.as_secs()).unwrap_or(60))
            .clamp(1, 600);
        let timeout = Duration::from_secs(seconds);
        context.execution_timeout = timeout;
        let caller = context.cancellation.clone();
        let tool_cancellation = caller.child_token();
        let work = {
            let tool = tool.clone();
            let context = context.clone();
            let arguments = arguments.clone();
            let cancellation = tool_cancellation.clone();
            async move {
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
        let mut completed = Vec::with_capacity(calls.len());
        let mut index = 0;
        while index < calls.len() {
            if cancellation.is_cancelled() {
                return Err(AgentError::cancelled());
            }
            let call = &calls[index];
            let tool = context
                .run_tools
                .as_ref()
                .and_then(|tools| {
                    tools
                        .iter()
                        .find(|tool| tool.name().eq_ignore_ascii_case(&call.function.name))
                        .cloned()
                })
                .or_else(|| self.registry.try_get(&call.function.name));
            let parallel = tool
                .as_ref()
                .is_some_and(|tool| !tool.is_destructive() && !tool.is_proxy());
            if parallel {
                let mut end = index + 1;
                while end < calls.len() {
                    let next = &calls[end];
                    let tool = context
                        .run_tools
                        .as_ref()
                        .and_then(|tools| {
                            tools
                                .iter()
                                .find(|tool| tool.name().eq_ignore_ascii_case(&next.function.name))
                                .cloned()
                        })
                        .or_else(|| self.registry.try_get(&next.function.name));
                    if !tool
                        .as_ref()
                        .is_some_and(|tool| !tool.is_destructive() && !tool.is_proxy())
                    {
                        break;
                    }
                    end += 1;
                }
                let jobs = calls[index..end]
                    .iter()
                    .map(|call| self.execute_one(call, context, cancellation.clone()));
                let group = join_all(jobs).await;
                for execution in group {
                    completed.push(execution?);
                }
                index = end;
            } else {
                completed.push(
                    self.execute_one(call, context, cancellation.clone())
                        .await?,
                );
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
        let arguments = if call.function.arguments.trim().is_empty() {
            serde_json::json!({})
        } else {
            serde_json::from_str(&call.function.arguments).unwrap_or_else(|_| serde_json::json!({}))
        };
        let tool_context = ToolExecutionContext::new(call, context, cancellation);
        let result = self
            .execute(&call.function.name, arguments, tool_context)
            .await?;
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
