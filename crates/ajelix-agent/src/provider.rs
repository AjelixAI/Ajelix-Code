use crate::context::{state_keys, AgentRunContext};
use crate::error::{AgentError, ErrorKind, Result};
use crate::message::{AgentContent, AgentContentPart, AgentMessage, AgentToolCall};
use crate::observer::{LlmCallObserver, LlmCallRecord};
use crate::response::AgentResponse;
use crate::tokenizer::Tokenizer;
use crate::tools::{ProviderTool, ToolRegistry};
use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures::{FutureExt, Stream, StreamExt};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fmt;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub type ProviderStream =
    Pin<Box<dyn Stream<Item = Result<ProviderResponseChunk>> + Send + 'static>>;
pub type RequestTransform =
    Arc<dyn Fn(Map<String, Value>, &AgentRunContext) -> Map<String, Value> + Send + Sync>;
pub type MessageTransform =
    Arc<dyn Fn(&AgentMessage, Map<String, Value>) -> Map<String, Value> + Send + Sync>;
pub type ModelResolver = Arc<dyn Fn(&str) -> Option<ModelResolution> + Send + Sync>;

/// The model and named HTTP client selected for a registry model id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelResolution {
    pub http_client_name: String,
    pub model_id: String,
}

impl ModelResolution {
    pub fn new(http_client_name: impl Into<String>, model_id: impl Into<String>) -> Self {
        Self {
            http_client_name: http_client_name.into(),
            model_id: model_id.into(),
        }
    }
}

/// Host-supplied configuration for an OpenAI-compatible chat-completions API.
/// No vendor endpoint or model is imposed by the engine.
#[derive(Clone)]
pub struct ProviderConfig {
    pub base_url: String,
    pub api_key: String,
    pub default_model: String,
    pub vision_model: String,
    pub reasoning_effort: Option<String>,
    pub use_backup_routing: bool,
    pub backup_model_map: HashMap<String, String>,
    pub max_context_tokens: usize,
    pub supports_streaming: bool,
    pub supports_tools: bool,
    pub supports_reasoning: bool,
    /// `None` auto-detects reasoning, reasoning_content, then thinking.
    pub reasoning_field: Option<String>,
    pub custom_headers: HashMap<String, String>,
    pub request_transform: Option<RequestTransform>,
    pub message_transform: Option<MessageTransform>,
    pub model_resolver: Option<ModelResolver>,
    /// Reqwest equivalent of the SDK's named HttpClient registrations.
    pub named_clients: HashMap<String, Client>,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            api_key: String::new(),
            default_model: String::new(),
            vision_model: String::new(),
            reasoning_effort: None,
            use_backup_routing: false,
            backup_model_map: HashMap::new(),
            max_context_tokens: crate::defaults::provider::MAX_CONTEXT_TOKENS,
            supports_streaming: crate::defaults::provider::SUPPORTS_STREAMING,
            supports_tools: crate::defaults::provider::SUPPORTS_TOOLS,
            supports_reasoning: false,
            reasoning_field: None,
            custom_headers: HashMap::new(),
            request_transform: None,
            message_transform: None,
            model_resolver: None,
            named_clients: HashMap::new(),
        }
    }
}

impl fmt::Debug for ProviderConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderConfig")
            .field("base_url", &self.base_url)
            .field("default_model", &self.default_model)
            .field("vision_model", &self.vision_model)
            .field("reasoning_effort", &self.reasoning_effort)
            .field("use_backup_routing", &self.use_backup_routing)
            .field("max_context_tokens", &self.max_context_tokens)
            .field("supports_streaming", &self.supports_streaming)
            .field("supports_tools", &self.supports_tools)
            .field("supports_reasoning", &self.supports_reasoning)
            .field("reasoning_field", &self.reasoning_field)
            .field(
                "custom_headers",
                &self.custom_headers.keys().collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderResponseChunk {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<AgentToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    pub is_complete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream_id: Option<String>,
}

#[async_trait]
pub trait AIProvider: Send + Sync {
    fn provider_name(&self) -> &str;

    async fn send_message(
        &self,
        messages: Vec<AgentMessage>,
        context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<AgentResponse>;

    /// Dispatches the request before returning. Initial HTTP failures are
    /// returned directly; failures after response headers are stream items.
    async fn send_message_streaming(
        &self,
        messages: Vec<AgentMessage>,
        context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<ProviderStream>;

    fn get_tools(&self) -> Vec<ProviderTool>;
}

pub struct OpenAiCompatibleProvider {
    config: ProviderConfig,
    tool_registry: ToolRegistry,
    client: Client,
    /// One silent SSE line read may take 10..=3600 seconds (SDK default 120).
    pub read_idle_timeout_seconds: u64,
}

impl fmt::Debug for OpenAiCompatibleProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatibleProvider")
            .field("config", &self.config)
            .field("read_idle_timeout_seconds", &self.read_idle_timeout_seconds)
            .finish_non_exhaustive()
    }
}

impl OpenAiCompatibleProvider {
    pub const PROVIDER_NAME: &'static str = "OpenAI-Compatible";

    pub fn new(config: ProviderConfig, tool_registry: ToolRegistry) -> Self {
        Self::with_client(config, tool_registry, Client::new())
    }

    pub fn with_client(
        config: ProviderConfig,
        tool_registry: ToolRegistry,
        client: Client,
    ) -> Self {
        Self {
            config,
            tool_registry,
            client,
            read_idle_timeout_seconds: 120,
        }
    }

    pub fn config(&self) -> &ProviderConfig {
        &self.config
    }
    pub fn tool_registry(&self) -> &ToolRegistry {
        &self.tool_registry
    }

    /// Build the exact JSON object sent to chat/completions. This public seam
    /// also lets hosts validate vendor transforms without performing HTTP IO.
    pub async fn build_request_body(
        &self,
        messages: &[AgentMessage],
        model: &str,
        context: &AgentRunContext,
        cancellation: &CancellationToken,
    ) -> Result<Map<String, Value>> {
        let formatted = messages
            .iter()
            .map(|message| Value::Object(self.format_message(message)))
            .collect::<Vec<_>>();
        let mut body = Map::new();
        body.insert("model".into(), Value::String(model.to_owned()));
        body.insert("messages".into(), Value::Array(formatted));
        body.insert("stream".into(), Value::Bool(true));
        body.insert(
            "stream_options".into(),
            serde_json::json!({"include_usage": true}),
        );

        // Null/unset means provider default, including max_tokens=0.
        if let Some(temperature) = context.temperature {
            body.insert("temperature".into(), serde_json::json!(temperature));
        }
        if let Some(top_p) = context.top_p {
            body.insert("top_p".into(), serde_json::json!(top_p));
        }
        if let Some(max_tokens) = context.max_output_tokens.filter(|value| *value > 0) {
            body.insert("max_tokens".into(), serde_json::json!(max_tokens));
        }

        if context
            .current_agent_id
            .as_deref()
            .is_some_and(|id| !id.is_empty())
            && self.config.supports_tools
        {
            let tools = if let Some(run_tools) =
                context.run_tools.as_ref().filter(|tools| !tools.is_empty())
            {
                let registry = ToolRegistry::new();
                registry.register_tools(run_tools.iter().cloned());
                registry
                    .to_provider_tools_for_context(Some(context), None, cancellation)
                    .await
            } else {
                self.tool_registry
                    .to_provider_tools_for_context(
                        Some(context),
                        context.allowed_tools.as_ref(),
                        cancellation,
                    )
                    .await
            };
            if !tools.is_empty() {
                body.insert("tools".into(), serde_json::to_value(tools)?);
            }
        }

        let reasoning_effort = context
            .reasoning_effort
            .as_ref()
            .or(self.config.reasoning_effort.as_ref());
        if let Some(effort) = reasoning_effort.filter(|effort| !effort.is_empty()) {
            body.insert(
                "reasoning_effort".into(),
                Value::String(if effort == "off" {
                    "disable".into()
                } else {
                    effort.clone()
                }),
            );
        }

        if let Some(transform) = &self.config.request_transform {
            body = transform(body, context);
        }
        Ok(body)
    }

    pub fn format_message(&self, message: &AgentMessage) -> Map<String, Value> {
        let mut formatted = Map::new();
        formatted.insert("role".into(), Value::String(message.role.clone()));

        if message.role == "tool" && !message.is_multipart_content() {
            formatted.insert(
                "content".into(),
                Value::String(message.content_as_display_text().unwrap_or_default()),
            );
            if let Some(call_id) = &message.tool_call_id {
                formatted.insert("tool_call_id".into(), Value::String(call_id.clone()));
            }
            return self.apply_message_transform(message, formatted);
        }

        if message.role == "tool" {
            // Native image/file parts from a tool are presented as a user upload.
            formatted.insert("role".into(), Value::String("user".into()));
        }

        match &message.content {
            Some(AgentContent::Parts(parts)) => {
                let content = parts.iter().map(format_content_part).collect::<Vec<_>>();
                formatted.insert("content".into(), Value::Array(content));
            }
            _ => {
                formatted.insert(
                    "content".into(),
                    Value::String(message.content_as_display_text().unwrap_or_default()),
                );
            }
        }

        if let Some(calls) = message
            .tool_calls
            .as_ref()
            .filter(|calls| !calls.is_empty())
        {
            let calls = calls
                .iter()
                .map(|call| {
                    let arguments = serde_json::from_str::<Value>(&call.function.arguments)
                        .ok()
                        .and_then(|value| serde_json::to_string(&value).ok())
                        .unwrap_or_else(|| "{}".into());
                    serde_json::json!({
                        "id": call.id,
                        "type": "function",
                        "function": {"name": call.function.name, "arguments": arguments}
                    })
                })
                .collect::<Vec<_>>();
            formatted.insert("tool_calls".into(), Value::Array(calls));
        }

        if message.role == "assistant" {
            let reasoning = message
                .reasoning
                .as_ref()
                .filter(|value| !value.is_empty())
                .or(message
                    .reasoning_content
                    .as_ref()
                    .filter(|value| !value.is_empty()));
            if let Some(reasoning) = reasoning {
                formatted.insert("reasoning_content".into(), Value::String(reasoning.clone()));
            }
        }

        self.apply_message_transform(message, formatted)
    }

    fn apply_message_transform(
        &self,
        message: &AgentMessage,
        formatted: Map<String, Value>,
    ) -> Map<String, Value> {
        self.config
            .message_transform
            .as_ref()
            .map(|transform| transform(message, formatted.clone()))
            .unwrap_or(formatted)
    }

    /// o200k_base estimate over the serialized provider-neutral messages.
    /// Tokenizer::count contains the SDK chars/4 degradation path.
    pub fn estimate_prompt_tokens(messages: &[AgentMessage]) -> u64 {
        prompt_tokenizer().count_messages(messages) as u64
    }

    fn estimate_serialized_prompt(messages: &Value) -> u64 {
        serde_json::to_string(messages)
            .map(|json| prompt_tokenizer().count(&json) as u64)
            .unwrap_or(0)
    }

    pub fn parse_stream_chunk(&self, json: &str) -> Result<Option<ProviderResponseChunk>> {
        Self::parse_stream_chunk_with_field(json, self.config.reasoning_field.as_deref())
    }

    fn parse_stream_chunk_with_field(
        json: &str,
        reasoning_field: Option<&str>,
    ) -> Result<Option<ProviderResponseChunk>> {
        let root: Value = serde_json::from_str(json)?;
        let root_object = root
            .as_object()
            .ok_or_else(|| AgentError::provider("Provider SSE payload must be a JSON object"))?;

        if let Some(error) = root_object.get("error") {
            let message = error.get("message").and_then(Value::as_str).unwrap_or(json);
            let code = error
                .get("code")
                .and_then(Value::as_u64)
                .and_then(|code| u16::try_from(code).ok());
            let lower = message.to_lowercase();
            let transient = matches!(code, Some(429 | 502 | 503 | 504))
                || [
                    "rate limit",
                    "rate_limit",
                    "too many requests",
                    "request rate",
                    "upstream error",
                    "overloaded",
                    "server_error",
                    "temporarily unavailable",
                    "provider error",
                    "an error occurred",
                    "response ended",
                    "ended prematurely",
                ]
                .iter()
                .any(|needle| lower.contains(needle));
            let status = code.unwrap_or(if transient { 429 } else { 500 });
            let kind = if transient {
                ErrorKind::RateLimit
            } else {
                ErrorKind::Http
            };
            return Err(AgentError::new(kind, format!("Provider error: {message}"))
                .with_status(status)
                .recoverable(transient));
        }

        let usage = root_object.get("usage").filter(|usage| usage.is_object());
        let has_choices = root_object
            .get("choices")
            .and_then(Value::as_array)
            .is_some_and(|choices| !choices.is_empty());
        if let Some(usage) = usage.filter(|_| !has_choices) {
            return Ok(Some(ProviderResponseChunk {
                prompt_tokens: number_field(usage, "prompt_tokens"),
                completion_tokens: number_field(usage, "completion_tokens"),
                cached_tokens: cached_tokens(usage),
                cache_write_tokens: number_field(usage, "cache_creation_input_tokens"),
                cost: extract_cost(usage, &root),
                ..ProviderResponseChunk::default()
            }));
        }

        let Some(choice) = root_object
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
        else {
            return Ok(None);
        };
        let Some(delta) = choice.get("delta").filter(|delta| delta.is_object()) else {
            return Ok(None);
        };

        let content = delta
            .get("content")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let reasoning = Self::extract_reasoning(delta, reasoning_field);
        let tool_calls = delta
            .get("tool_calls")
            .and_then(Value::as_array)
            .map(|calls| {
                calls
                    .iter()
                    .map(|call| {
                        let index = call.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                        let id = call.get("id").and_then(Value::as_str).unwrap_or("");
                        let function = call.get("function");
                        let name = function
                            .and_then(|function| function.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let arguments = function
                            .and_then(|function| function.get("arguments"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        AgentToolCall::new(id, index, name, arguments)
                    })
                    .collect::<Vec<_>>()
            });
        let finish_reason = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let prompt_tokens = usage.and_then(|usage| number_field(usage, "prompt_tokens"));
        let completion_tokens = usage.and_then(|usage| number_field(usage, "completion_tokens"));
        let cached = usage.and_then(cached_tokens);
        let cache_write =
            usage.and_then(|usage| number_field(usage, "cache_creation_input_tokens"));
        let cost = usage.and_then(|usage| extract_cost(usage, &root));
        let upstream_id = root_object
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_owned);

        Ok(Some(ProviderResponseChunk {
            content,
            reasoning,
            tool_calls,
            cost,
            prompt_tokens,
            completion_tokens,
            cached_tokens: cached,
            cache_write_tokens: cache_write,
            is_complete: finish_reason.as_deref() == Some("stop"),
            finish_reason,
            upstream_id,
        }))
    }

    fn extract_reasoning(delta: &Value, reasoning_field: Option<&str>) -> Option<String> {
        if let Some(field) = reasoning_field.filter(|field| !field.is_empty()) {
            return delta.get(field).and_then(Value::as_str).map(str::to_owned);
        }
        ["reasoning", "reasoning_content", "thinking"]
            .iter()
            .find_map(|field| delta.get(*field).and_then(Value::as_str).map(str::to_owned))
    }

    fn resolve_model(&self, context: &AgentRunContext) -> (String, Client, String) {
        let model = if context.model.is_empty() || context.model == "default" {
            self.config.default_model.clone()
        } else {
            context.model.clone()
        };
        let resolution = self
            .config
            .model_resolver
            .as_ref()
            .and_then(|resolver| resolver(&model));
        let actual_model = resolution
            .as_ref()
            .map(|resolved| resolved.model_id.clone())
            .unwrap_or(model);
        let client = resolution
            .as_ref()
            .and_then(|resolved| self.config.named_clients.get(&resolved.http_client_name))
            .cloned()
            .unwrap_or_else(|| self.client.clone());
        let base = context
            .state
            .string(state_keys::LLM_BASE_URL)
            .unwrap_or(&self.config.base_url)
            .to_owned();
        (actual_model, client, base)
    }

    fn observer(context: &AgentRunContext) -> Option<Arc<dyn LlmCallObserver>> {
        context.llm_observer.clone().or_else(|| {
            context
                .state
                .get_cloned::<Arc<dyn LlmCallObserver>>(state_keys::LLM_CALL_OBSERVER)
        })
    }
}

#[async_trait]
impl AIProvider for OpenAiCompatibleProvider {
    fn provider_name(&self) -> &str {
        Self::PROVIDER_NAME
    }

    async fn send_message(
        &self,
        messages: Vec<AgentMessage>,
        context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<AgentResponse> {
        let agent_id = context
            .current_agent_id
            .clone()
            .unwrap_or_else(|| "agent".into());
        let mut stream = self
            .send_message_streaming(messages, context, cancellation)
            .await?;
        let mut content = String::new();
        let mut reasoning = String::new();
        let mut prompt_tokens = 0;
        let mut completion_tokens = 0;
        let mut cost = 0.0;
        while let Some(item) = stream.next().await {
            let chunk = item?;
            if let Some(value) = chunk.content {
                content.push_str(&value);
            }
            if let Some(value) = chunk.reasoning {
                reasoning.push_str(&value);
            }
            if let Some(value) = chunk.prompt_tokens {
                prompt_tokens = value;
            }
            if let Some(value) = chunk.completion_tokens {
                completion_tokens = value;
            }
            if let Some(value) = chunk.cost {
                cost = value;
            }
        }
        let mut response = AgentResponse::success(
            agent_id,
            content,
            (!reasoning.is_empty()).then_some(reasoning),
        );
        response.prompt_tokens = prompt_tokens;
        response.completion_tokens = completion_tokens;
        response.cost = cost;
        response.is_complete = true;
        Ok(response)
    }

    async fn send_message_streaming(
        &self,
        messages: Vec<AgentMessage>,
        context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<ProviderStream> {
        let started_at = Utc::now();
        let (model, client, api_base) = self.resolve_model(&context);
        let provider_name = context
            .state
            .string(state_keys::LLM_PROVIDER_NAME)
            .unwrap_or(Self::PROVIDER_NAME)
            .to_owned();
        let mut record = LlmCallRecord::new(provider_name, model.clone(), started_at);
        record.api_base = Some(api_base.clone());
        record.chat_id = Some(context.chat_id);
        record.project_id = Some(context.project_id);
        record.end_user_id = (!context.user_id.is_empty()).then(|| context.user_id.clone());
        record.agent_name = context.current_agent_id.clone();
        record.attempt = context
            .state
            .u64(state_keys::LLM_CALL_ATTEMPT)
            .and_then(|attempt| u32::try_from(attempt).ok())
            .filter(|attempt| *attempt >= 1);
        record.user_agent = self
            .config
            .custom_headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("user-agent"))
            .map(|(_, value)| value.clone());
        let observer = Self::observer(&context);
        let mut observation = ObservationGuard::new(observer, record);

        let result = self
            .dispatch(
                &messages,
                &context,
                &model,
                &client,
                &api_base,
                &cancellation,
                &mut observation,
            )
            .await;
        match result {
            Ok((response, request_body)) => {
                let idle_seconds = self.read_idle_timeout_seconds.clamp(10, 3600);
                let reasoning_field = self.config.reasoning_field.clone();
                let stream = build_sse_stream(
                    response,
                    request_body,
                    observation,
                    cancellation,
                    Duration::from_secs(idle_seconds),
                    reasoning_field,
                );
                Ok(Box::pin(stream))
            }
            Err(error) => {
                observation.finish_error(&error).await;
                Err(error)
            }
        }
    }

    fn get_tools(&self) -> Vec<ProviderTool> {
        self.tool_registry.to_provider_tools(None)
    }
}

impl OpenAiCompatibleProvider {
    #[allow(clippy::too_many_arguments)]
    async fn dispatch(
        &self,
        messages: &[AgentMessage],
        context: &AgentRunContext,
        model: &str,
        client: &Client,
        api_base: &str,
        cancellation: &CancellationToken,
        observation: &mut ObservationGuard,
    ) -> Result<(reqwest::Response, Vec<u8>)> {
        let body = match self
            .build_request_body(messages, model, context, cancellation)
            .await
        {
            Ok(body) => body,
            Err(error) => return Err(error),
        };
        if let Some(messages) = body.get("messages") {
            observation
                .state
                .lock()
                .expect("observation mutex")
                .estimated_prompt_tokens = Self::estimate_serialized_prompt(messages);
        }
        let json = serde_json::to_vec(&body)?;
        observation
            .state
            .lock()
            .expect("observation mutex")
            .record
            .request_bytes = json.len();

        if api_base.trim().is_empty() {
            return Err(AgentError::invalid("Provider base URL is empty"));
        }
        let url = chat_completions_url(api_base);
        let override_key = context.state.string(state_keys::LLM_API_KEY);
        let api_key = override_key
            .filter(|key| !key.trim().is_empty())
            .unwrap_or(&self.config.api_key);
        let mut request = client
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/json");
        if !api_key.trim().is_empty() {
            request = request.header(
                reqwest::header::AUTHORIZATION,
                format!("Bearer {}", api_key.trim()),
            );
        }
        for (name, value) in &self.config.custom_headers {
            request = request.header(name, value);
        }
        let request = request
            .body(json.clone())
            .build()
            .map_err(AgentError::from)?;
        observation
            .state
            .lock()
            .expect("observation mutex")
            .record
            .request_sent_at = Some(Utc::now());

        let response = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(AgentError::cancelled()),
            response = client.execute(request) => response.map_err(AgentError::from)?,
        };
        if !response.status().is_success() {
            let status = response.status();
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(parse_retry_after);
            let error_body = tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err(AgentError::cancelled()),
                body = response.text() => body.unwrap_or_else(|error| error.to_string()),
            };
            let code = format!("HTTP {status}");
            let message = if status == StatusCode::UNAUTHORIZED {
                format!("Provider authentication failed: {error_body}")
            } else {
                format!("Provider returned {}: {error_body}", status.as_u16())
            };
            let transient = matches!(status.as_u16(), 429 | 500 | 502 | 503 | 504);
            let kind = if status == StatusCode::UNAUTHORIZED {
                ErrorKind::Provider
            } else if transient {
                ErrorKind::RateLimit
            } else {
                ErrorKind::Http
            };
            let mut error = AgentError::new(kind, message)
                .with_code(code)
                .with_status(status.as_u16())
                .recoverable(transient);
            if let Some(delay) = retry_after {
                error = error.with_retry_after(delay);
            }
            return Err(error);
        }
        Ok((response, json))
    }
}

fn chat_completions_url(base: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    if base.to_ascii_lowercase().ends_with("chat/completions") {
        base.to_owned()
    } else {
        format!("{base}/chat/completions")
    }
}

fn parse_retry_after(value: &str) -> Option<Duration> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<i64>() {
        return Some(Duration::from_secs(seconds.max(0) as u64));
    }
    let date = DateTime::parse_from_rfc2822(value)
        .ok()
        .or_else(|| DateTime::parse_from_rfc3339(value).ok())?;
    let delay = date.with_timezone(&Utc) - Utc::now();
    Some(Duration::from_millis(delay.num_milliseconds().max(0) as u64))
}

fn number_field(value: &Value, field: &str) -> Option<u64> {
    value.get(field).and_then(Value::as_u64)
}

fn cached_tokens(usage: &Value) -> Option<u64> {
    usage
        .get("prompt_tokens_details")?
        .get("cached_tokens")?
        .as_u64()
}

fn extract_cost(usage: &Value, root: &Value) -> Option<f64> {
    if usage.get("is_byok").and_then(Value::as_bool) == Some(true) {
        if let Some(cost) = usage
            .get("cost_details")
            .and_then(|details| details.get("upstream_inference_cost"))
            .and_then(Value::as_f64)
        {
            return Some(cost);
        }
    }
    if let Some(cost) = usage.get("cost").and_then(Value::as_f64) {
        return Some(cost);
    }
    match root.get("cost") {
        Some(Value::Object(cost)) => cost.get("request_cost_usd").and_then(Value::as_f64),
        Some(Value::Number(cost)) => cost.as_f64(),
        _ => None,
    }
}

fn format_content_part(part: &AgentContentPart) -> Value {
    match part {
        AgentContentPart::Text { text } => serde_json::json!({"type": "text", "text": text}),
        AgentContentPart::ImageUrl { image_url } => {
            let mut data = Map::new();
            data.insert("url".into(), Value::String(image_url.url.clone()));
            if let Some(detail) = &image_url.detail {
                data.insert("detail".into(), Value::String(detail.clone()));
            }
            serde_json::json!({"type": "image_url", "image_url": Value::Object(data)})
        }
        AgentContentPart::File { file } => serde_json::json!({
            "type": "file",
            "file": {"filename": file.filename, "file_data": file.file_data}
        }),
    }
}

fn split_inline_reasoning(chunk: &mut ProviderResponseChunk, inside_reasoning: &mut bool) {
    let Some(text) = chunk.content.as_deref() else {
        return;
    };
    if text.is_empty() {
        return;
    }
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut rest = text;
    loop {
        if !*inside_reasoning {
            if let Some(open) = rest.find("<reasoning>") {
                content.push_str(&rest[..open]);
                *inside_reasoning = true;
                rest = &rest[open + "<reasoning>".len()..];
            } else {
                content.push_str(rest);
                break;
            }
        } else if let Some(close) = rest.find("</reasoning>") {
            reasoning.push_str(&rest[..close]);
            *inside_reasoning = false;
            rest = &rest[close + "</reasoning>".len()..];
        } else {
            reasoning.push_str(rest);
            break;
        }
    }
    chunk.content = (!content.trim().is_empty()).then_some(content);
    if !reasoning.is_empty() {
        chunk
            .reasoning
            .get_or_insert_with(String::new)
            .push_str(&reasoning);
    }
}

struct ObservationState {
    record: LlmCallRecord,
    estimated_prompt_tokens: u64,
    streamed_tokens: u64,
    delivered: bool,
}

struct ObservationGuard {
    observer: Option<Arc<dyn LlmCallObserver>>,
    state: Arc<Mutex<ObservationState>>,
}

impl ObservationGuard {
    fn new(observer: Option<Arc<dyn LlmCallObserver>>, record: LlmCallRecord) -> Self {
        Self {
            observer,
            state: Arc::new(Mutex::new(ObservationState {
                record,
                estimated_prompt_tokens: 0,
                streamed_tokens: 0,
                delivered: false,
            })),
        }
    }

    fn update(&self, update: impl FnOnce(&mut ObservationState)) {
        let mut state = self.state.lock().expect("observation mutex");
        update(&mut state);
    }

    fn take_record(&mut self, status: &str, error_code: Option<String>) -> Option<LlmCallRecord> {
        let mut state = self.state.lock().expect("observation mutex");
        if state.delivered {
            return None;
        }
        state.delivered = true;
        let missing_prompt = state.record.prompt_tokens.is_none();
        let missing_completion = state.record.completion_tokens.is_none();
        if missing_prompt {
            state.record.prompt_tokens = Some(state.estimated_prompt_tokens);
        }
        if missing_completion {
            state.record.completion_tokens = Some(state.streamed_tokens);
        }
        if missing_prompt || missing_completion {
            state.record.tags_csv = Some(format!(
                "interrupt_tokens={},prompt_estimated={}",
                state.streamed_tokens,
                if missing_prompt { "true" } else { "false" },
            ));
        }
        state.record.status = status.to_owned();
        state.record.error_code = error_code;
        state.record.ended_at = Utc::now();
        Some(state.record.clone())
    }

    async fn finish(&mut self, status: &str, error_code: Option<String>) {
        let Some(record) = self.take_record(status, error_code) else {
            return;
        };
        let Some(observer) = &self.observer else {
            return;
        };
        // Observer failure/panic never changes the provider outcome.
        let _ = AssertUnwindSafe(observer.on_llm_call(record, CancellationToken::new()))
            .catch_unwind()
            .await;
    }

    async fn finish_error(&mut self, error: &AgentError) {
        let status = if error.kind == ErrorKind::Cancelled {
            "Cancelled"
        } else {
            "Failed"
        };
        let code = error
            .code
            .clone()
            .or_else(|| error.http_status.map(|status| format!("HTTP {status}")));
        self.finish(status, code).await;
    }
}

impl Drop for ObservationGuard {
    fn drop(&mut self) {
        let Some(record) = self.take_record("Cancelled", None) else {
            return;
        };
        let Some(observer) = self.observer.clone() else {
            return;
        };
        // Dropping a stream is cancellation/abandonment. Observation remains
        // asynchronous and uses a non-cancelled token just like the SDK finally.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let _ = AssertUnwindSafe(observer.on_llm_call(record, CancellationToken::new()))
                    .catch_unwind()
                    .await;
            });
        }
    }
}

fn build_sse_stream(
    response: reqwest::Response,
    _request_body: Vec<u8>,
    mut observation: ObservationGuard,
    cancellation: CancellationToken,
    idle_budget: Duration,
    reasoning_field: Option<String>,
) -> impl Stream<Item = Result<ProviderResponseChunk>> + Send + 'static {
    async_stream::stream! {
        let mut body = Box::pin(response.bytes_stream());
        let mut buffered = Vec::new();
        let mut inside_reasoning = false;
        let mut received_any_content = false;
        let mut deferred_cost = None;

        loop {
            let line = tokio::select! {
                biased;
                _ = cancellation.cancelled() => {
                    let error = AgentError::cancelled();
                    observation.finish_error(&error).await;
                    yield Err(error);
                    return;
                }
                _ = tokio::time::sleep(idle_budget) => {
                    let error = AgentError::timeout(format!(
                        "LlmStreamIdleTimeout: no SSE data for {}s.", idle_budget.as_secs()
                    )).recoverable(true);
                    observation.finish_error(&error).await;
                    yield Err(error);
                    return;
                }
                line = next_sse_line(&mut body, &mut buffered) => line,
            };
            let line = match line {
                Ok(Some(line)) => line,
                Ok(None) => break,
                Err(error) => {
                    observation.finish_error(&error).await;
                    yield Err(error);
                    return;
                }
            };
            let line = line.strip_suffix('\r').unwrap_or(&line);
            if line.trim().is_empty() { continue; }

            if line.starts_with(": cost") || line.starts_with(":cost") {
                if let Some(open) = line.find('{') {
                    if let Ok(cost) = serde_json::from_str::<Value>(&line[open..]) {
                        deferred_cost = cost.get("request_cost_usd").and_then(Value::as_f64).or(deferred_cost);
                    }
                }
                continue;
            }
            let Some(data) = line.strip_prefix("data: ") else { continue };
            if data == "[DONE]" {
                observation.finish("Completed", None).await;
                yield Ok(ProviderResponseChunk {
                    cost: deferred_cost,
                    is_complete: true,
                    ..ProviderResponseChunk::default()
                });
                return;
            }

            let parsed = parse_chunk_with_reasoning_field(data, reasoning_field.as_deref());
            let mut chunk = match parsed {
                Ok(Some(chunk)) => chunk,
                Ok(None) => continue,
                Err(error) if error.kind == ErrorKind::Serialization => continue,
                Err(error) => {
                    observation.finish_error(&error).await;
                    yield Err(error);
                    return;
                }
            };

            observation.update(|state| {
                if state.record.upstream_id.is_none() && chunk.upstream_id.is_some() {
                    state.record.upstream_id = chunk.upstream_id.clone();
                }
            });
            if deferred_cost.is_some() && chunk.cost.is_none() { chunk.cost = deferred_cost; }
            if chunk.content.as_deref().is_some_and(|content| content.contains("<reasoning>")) || inside_reasoning {
                split_inline_reasoning(&mut chunk, &mut inside_reasoning);
            }
            let has_payload = chunk.content.as_deref().is_some_and(|content| !content.is_empty())
                || chunk.reasoning.as_deref().is_some_and(|reasoning| !reasoning.is_empty())
                || chunk.tool_calls.is_some();
            observation.update(|state| {
                if has_payload {
                    received_any_content = true;
                    if state.record.first_token_at.is_none() { state.record.first_token_at = Some(Utc::now()); }
                }
                if chunk.prompt_tokens.is_some() { state.record.prompt_tokens = chunk.prompt_tokens; }
                if chunk.completion_tokens.is_some() { state.record.completion_tokens = chunk.completion_tokens; }
                if chunk.cached_tokens.is_some() { state.record.cached_read_tokens = chunk.cached_tokens; }
                if chunk.cache_write_tokens.is_some() { state.record.cache_write_tokens = chunk.cache_write_tokens; }
                if chunk.cost.is_some() { state.record.provider_reported_cost_usd = chunk.cost; }
                if let Some(content) = &chunk.content {
                    state.record.completion_text.get_or_insert_with(String::new).push_str(content);
                    state.streamed_tokens += 1;
                }
                if let Some(reasoning) = &chunk.reasoning {
                    state.record.reasoning_text.get_or_insert_with(String::new).push_str(reasoning);
                }
            });
            yield Ok(chunk);
        }

        let message = if received_any_content {
                "Response ended prematurely — provider closed connection mid-stream"
            } else {
                "Response ended prematurely — provider sent no content"
            };
            let error = AgentError::new(ErrorKind::Http, message)
                .with_code("HTTP stream ended without [DONE]").recoverable(true);
            observation.finish_error(&error).await;
            yield Err(error);
    }
}

fn parse_chunk_with_reasoning_field(
    json: &str,
    reasoning_field: Option<&str>,
) -> Result<Option<ProviderResponseChunk>> {
    OpenAiCompatibleProvider::parse_stream_chunk_with_field(json, reasoning_field)
}

async fn next_sse_line<S>(stream: &mut S, buffered: &mut Vec<u8>) -> Result<Option<String>>
where
    S: Stream<Item = std::result::Result<Bytes, reqwest::Error>> + Unpin,
{
    loop {
        if let Some(newline) = buffered.iter().position(|byte| *byte == b'\n') {
            let bytes = buffered.drain(..=newline).collect::<Vec<_>>();
            return Ok(Some(
                String::from_utf8_lossy(&bytes[..bytes.len() - 1]).into_owned(),
            ));
        }
        match stream.next().await {
            Some(Ok(bytes)) => buffered.extend_from_slice(&bytes),
            Some(Err(error)) => return Err(AgentError::from(error)),
            None if buffered.is_empty() => return Ok(None),
            None => {
                let bytes = std::mem::take(buffered);
                return Ok(Some(String::from_utf8_lossy(&bytes).into_owned()));
            }
        }
    }
}

fn prompt_tokenizer() -> &'static Tokenizer {
    static TOKENIZER: LazyLock<Tokenizer> = LazyLock::new(Tokenizer::o200k);
    &TOKENIZER
}
