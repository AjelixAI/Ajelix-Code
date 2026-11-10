//! Streaming agent loop, retry/reset handling and ordered tool execution.

use crate::context::{state_keys, AgentRunContext};
use crate::defaults;
use crate::error::{AgentError, ErrorKind};
use crate::loop_state::{LoopState, LoopStatus};
use crate::message::{AgentMessage, AgentToolCall};
use crate::provider::AIProvider;
use crate::response::{AgentResponse, AgentResponseUpdate, Metadata, UpdateStream};
use crate::run_collector::RunCollector;
use crate::tools::{ToolExecutor, ToolRegistry};
use crate::CancellationToken;
use futures::StreamExt;
use rand::Rng;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct AgentLoopOptions {
    pub max_depth: usize,
    pub max_consecutive_tool_calls: usize,
    pub timeout: Duration,
    pub streaming_max_retries: u32,
    pub max_empty_responses: u32,
}

impl Default for AgentLoopOptions {
    fn default() -> Self {
        Self {
            max_depth: defaults::agent_loop::MAX_DEPTH,
            max_consecutive_tool_calls: defaults::agent_loop::MAX_CONSECUTIVE_TOOL_CALLS,
            timeout: Duration::from_secs(defaults::agent_loop::TIMEOUT_MINUTES * 60),
            streaming_max_retries: defaults::resilience::streaming::MAX_RETRIES,
            max_empty_responses: defaults::resilience::streaming::MAX_EMPTY_RESPONSES,
        }
    }
}

#[derive(Clone)]
pub struct AgentLoop {
    provider: Arc<dyn AIProvider>,
    pub tools: ToolRegistry,
    executor: Arc<ToolExecutor>,
    pub options: AgentLoopOptions,
}

impl AgentLoop {
    pub fn new(
        provider: Arc<dyn AIProvider>,
        tools: ToolRegistry,
        executor: Arc<ToolExecutor>,
    ) -> Self {
        Self {
            provider,
            tools,
            executor,
            options: AgentLoopOptions::default(),
        }
    }

    pub fn with_options(mut self, options: AgentLoopOptions) -> Self {
        self.options = options;
        self
    }

    pub async fn execute(
        &self,
        messages: Vec<AgentMessage>,
        context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> AgentResponse {
        let agent_id = context
            .current_agent_id
            .clone()
            .unwrap_or_else(|| "agent".into());
        let mut collector = RunCollector::new(agent_id, context.model.clone());
        let mut stream = self.execute_streaming(messages, context, cancellation);
        while let Some(update) = stream.next().await {
            collector.apply(&update);
        }
        collector.response()
    }

    pub fn execute_streaming(
        &self,
        messages: Vec<AgentMessage>,
        mut context: AgentRunContext,
        cancellation: CancellationToken,
    ) -> UpdateStream {
        let this = self.clone();
        Box::pin(async_stream::stream! {
            let agent_id = context.current_agent_id.clone().unwrap_or_else(|| "agent".into());
            let mut message_list = messages;
            let mut state = LoopState { message_id: Some(context.chat_id.to_string()), ..LoopState::default() };
            let loop_token = cancellation.child_token();
            let timer_token = loop_token.clone();
            let timeout = this.options.timeout;
            let timer = tokio::spawn(async move {
                tokio::time::sleep(timeout).await;
                timer_token.cancel();
            });
            let _timer_guard = AbortTimer(timer);

            let user_message_id = message_list
                .iter()
                .rev()
                .find(|message| message.role == "user")
                .map(|message| message.id);
            yield message_start(&agent_id, &context, 0, user_message_id);

            'loop_iterations: while !is_terminal(state.status) && state.iteration < this.options.max_depth {
                if loop_token.is_cancelled() {
                    if cancellation.is_cancelled() {
                        state.status = LoopStatus::Cancelled;
                        yield AgentResponseUpdate::cancellation(&agent_id, "Operation cancelled");
                    } else {
                        state.status = LoopStatus::Timeout;
                        yield AgentResponseUpdate::error_update(
                            &agent_id,
                            "The request timed out. Please try again with a simpler request.",
                            Some("LOOP_TIMEOUT".into()), true,
                        );
                    }
                    flush_costs(&mut state, &mut context);
                    break;
                }

                if state.iteration > 0 {
                    if context
                        .steering
                        .as_ref()
                        .is_some_and(|stop| stop.is_requested())
                    {
                        state.status = LoopStatus::Completed;
                        break;
                    }
                    state.reset();
                    yield message_start(&agent_id, &context, state.iteration, user_message_id);
                }

                let max_attempts = this.options.streaming_max_retries + 1;
                let mut attempt = 1_u32;
                let mut provider_succeeded = false;

                'attempts: while attempt <= max_attempts {
                    state.reset_for_retry();
                    context.state.set(state_keys::LLM_CALL_ATTEMPT, attempt);
                    let mut content_written = false;
                    let mut failure: Option<AgentError> = None;

                    match this.provider.send_message_streaming(
                        message_list.clone(), context.clone(), loop_token.clone(),
                    ).await {
                        Err(error) => failure = Some(error),
                        Ok(mut provider_stream) => {
                            loop {
                                let next = tokio::select! {
                                    _ = loop_token.cancelled() => None,
                                    item = provider_stream.next() => item,
                                };
                                let Some(item) = next else { break; };
                                match item {
                                    Ok(chunk) => {
                                        if let Some(reasoning) = chunk.reasoning.filter(|v| !v.is_empty()) {
                                            state.reasoning.push_str(&reasoning);
                                            yield AgentResponseUpdate::reasoning_update(&agent_id, reasoning);
                                            content_written = true;
                                        }
                                        if let Some(content) = chunk.content.filter(|v| !v.is_empty()) {
                                            state.content.push_str(&content);
                                            yield AgentResponseUpdate::content_update(&agent_id, content);
                                            content_written = true;
                                        }
                                        if let Some(calls) = chunk.tool_calls {
                                            for call in calls {
                                                let key = slot_key(&state, &call);
                                                let (had_name, previous_len) = state.tool_call_builders.get(&key)
                                                    .map(|b| (b.name.is_some(), b.arguments_len())).unwrap_or((false, 0));
                                                let so_far = state.apply_tool_delta(
                                                    call.index, Some(&call.id),
                                                    Some(&call.function.name), Some(&call.function.arguments),
                                                );
                                                let builder = state.tool_call_builders.get(&key)
                                                    .or_else(|| state.tool_call_builders.iter()
                                                        .find(|(_, b)| b.index == call.index && b.id.as_deref() == Some(&call.id)).map(|(_, b)| b));
                                                let name_set = builder.as_ref().is_some_and(|b| b.name.is_some()) && !had_name;
                                                let args_added = builder.as_ref().is_some_and(|b| b.arguments_len() > previous_len);
                                                if name_set || args_added {
                                                    yield AgentResponseUpdate::tool_call_delta(
                                                        &agent_id, call.index,
                                                        builder.and_then(|b| b.name.clone()),
                                                        call.function.arguments.clone(), so_far,
                                                    );
                                                    content_written = true;
                                                }
                                            }
                                        }
                                        if let Some(cost) = chunk.cost { state.iteration_cost = cost; }
                                        if let Some(tokens) = chunk.prompt_tokens { state.iteration_prompt_tokens = tokens; }
                                        if let Some(tokens) = chunk.completion_tokens { state.iteration_completion_tokens = tokens; }
                                        if let Some(tokens) = chunk.cached_tokens { state.iteration_cached_tokens = tokens; }
                                        if let Some(reason) = chunk.finish_reason.filter(|v| !v.is_empty()) { state.finish_reason = Some(reason); }
                                    }
                                    Err(error) => { failure = Some(error); break; }
                                }
                            }
                        }
                    }

                    if loop_token.is_cancelled() {
                        state.status = if cancellation.is_cancelled() { LoopStatus::Cancelled } else { LoopStatus::Timeout };
                        if state.status == LoopStatus::Cancelled {
                            yield AgentResponseUpdate::cancellation(&agent_id, "Operation cancelled");
                        } else {
                            yield AgentResponseUpdate::error_update(&agent_id, "The request timed out. Please try again.", Some("TIMEOUT".into()), true);
                        }
                        break 'attempts;
                    }

                    if let Some(error) = failure {
                        let transient = is_transient_streaming_error(&error);
                        if transient && attempt < max_attempts {
                            let delay = streaming_retry_delay_ms(&error, attempt);
                            let reason = extract_user_facing_reason(&error);
                            if content_written {
                                yield AgentResponseUpdate::stream_reset(&agent_id, reason.clone());
                            }
                            yield AgentResponseUpdate::retrying(
                                &agent_id, attempt, max_attempts - 1, delay, &reason,
                            );
                            let sleep = tokio::time::sleep(Duration::from_millis(delay));
                            tokio::pin!(sleep);
                            tokio::select! {
                                _ = loop_token.cancelled() => {
                                    state.status = if cancellation.is_cancelled() { LoopStatus::Cancelled } else { LoopStatus::Timeout };
                                    break 'attempts;
                                }
                                _ = &mut sleep => {}
                            }
                            attempt += 1;
                            continue 'attempts;
                        }

                        state.status = if error.kind == ErrorKind::Timeout { LoopStatus::Timeout } else { LoopStatus::Error };
                        state.error_message = Some(error.message.clone());
                        state.exception = Some(error.clone());
                        let message = if error.kind == ErrorKind::Timeout {
                            "The request timed out. Please try again.".into()
                        } else if transient {
                            "Temporarily unavailable. Please try again in a moment.".into()
                        } else if matches!(error.http_status, Some(401 | 403)) {
                            provider_auth_message(&error)
                        } else {
                            "Something went wrong. Please try again.".into()
                        };
                        let code = error.http_status.map(|status| format!("HTTP_{status}"))
                            .unwrap_or_else(|| if error.kind == ErrorKind::Timeout { "TIMEOUT".into() } else { "PROVIDER_ERROR".into() });
                        yield AgentResponseUpdate::error_update(&agent_id, message, Some(code), transient || error.kind == ErrorKind::Timeout);
                        break 'attempts;
                    }

                    provider_succeeded = true;
                    break 'attempts;
                }

                if !provider_succeeded && !is_terminal(state.status) {
                    state.status = LoopStatus::Error;
                    state.error_message = Some("Temporarily unavailable after multiple retries".into());
                    yield AgentResponseUpdate::error_update(
                        &agent_id, "Temporarily unavailable. Please try again in a moment.",
                        Some("PROVIDER_UNAVAILABLE".into()), true,
                    );
                }

                state.finalize_tool_calls();
                flush_costs(&mut state, &mut context);
                if matches!(state.status, LoopStatus::Error | LoopStatus::Timeout | LoopStatus::Cancelled) { break; }

                let has_tool_calls = !state.tool_calls.is_empty()
                    && matches!(state.finish_reason.as_deref(), Some("tool_calls" | "stop") | None);
                if has_tool_calls {
                    state.status = LoopStatus::ToolCall;
                    let calls = state.tool_calls.clone();
                    let mut assistant = AgentMessage::assistant(state.content.clone());
                    assistant.reasoning = Some(state.reasoning.clone());
                    assistant.tool_calls = Some(calls.clone());
                    assistant.model = (!context.model.is_empty()).then(|| context.model.clone());
                    message_list.push(assistant);
                    yield AgentResponseUpdate::tool_calls_start(
                        &agent_id, calls.iter().map(|call| call.function.name.clone()).collect(),
                    );

                    let batch_hash = compute_batch_hash(&calls);
                    if state.last_tool_call_hash.as_deref() == Some(batch_hash.as_str()) {
                        state.consecutive_tool_count += 1;
                        if state.consecutive_tool_count >= this.options.max_consecutive_tool_calls {
                            yield AgentResponseUpdate::content_update(&agent_id, format!(
                                "The same tool call(s) were repeated {} times with identical arguments. Breaking to prevent infinite loop.",
                                this.options.max_consecutive_tool_calls,
                            ));
                            yield AgentResponseUpdate::tool_calls_end(&agent_id, Some("consecutive_limit".into()));
                            state.status = LoopStatus::MaxToolCallsExceeded;
                            break 'loop_iterations;
                        }
                    } else {
                        state.consecutive_tool_count = 1;
                        state.last_tool_call_hash = Some(batch_hash);
                    }

                    for call in &calls {
                        yield AgentResponseUpdate::tool_call_start(&agent_id, &call.id, &call.function.name);
                        yield AgentResponseUpdate::tool_call_executing(
                            &agent_id, &call.id, &call.function.name, &call.function.arguments,
                        );
                    }

                    match this.executor.execute_calls(&calls, &context, &loop_token).await {
                        Ok(executions) => {
                            for execution in executions {
                                let call = &execution.call;
                                let result = &execution.result;
                                message_list.push(execution.message.clone());
                                yield AgentResponseUpdate::tool_call_complete(
                                    &agent_id, &call.id, &call.function.name, &result.output,
                                    result.is_error, result.content_parts.clone(),
                                );
                                state.executed_tools.push(execution.record);
                            }
                            yield AgentResponseUpdate::tool_calls_end(&agent_id, None);
                            yield AgentResponseUpdate::turn_complete(&agent_id, state.iteration);
                        }
                        Err(error) if error.kind == ErrorKind::Cancelled || loop_token.is_cancelled() => {
                            state.status = if cancellation.is_cancelled() { LoopStatus::Cancelled } else { LoopStatus::Timeout };
                            if state.status == LoopStatus::Cancelled {
                                yield AgentResponseUpdate::cancellation(&agent_id, "Operation cancelled");
                            }
                            break;
                        }
                        Err(error) => {
                            state.status = LoopStatus::Error;
                            state.error_message = Some(error.message.clone());
                            yield AgentResponseUpdate::error_update(&agent_id, "Something went wrong. Please try again.", Some("TOOL_ERROR".into()), false);
                            break;
                        }
                    }
                } else if !state.content.is_empty() {
                    state.status = LoopStatus::Completed;
                } else if !state.reasoning.is_empty() {
                    state.status = LoopStatus::Continue;
                    let mut assistant = AgentMessage::assistant("");
                    assistant.reasoning = Some(state.reasoning.clone());
                    assistant.model = (!context.model.is_empty()).then(|| context.model.clone());
                    message_list.push(assistant);
                } else {
                    state.empty_response_count += 1;
                    if state.empty_response_count <= this.options.max_empty_responses {
                        continue 'loop_iterations;
                    }
                    state.status = LoopStatus::Error;
                    state.error_message = Some("Empty response received".into());
                    yield AgentResponseUpdate::error_update(
                        &agent_id, "No response received. Please try again.",
                        Some("EMPTY_RESPONSE".into()), true,
                    );
                    break;
                }
                state.iteration += 1;
            }

            if state.iteration >= this.options.max_depth && state.status != LoopStatus::Completed {
                state.status = LoopStatus::MaxDepthExceeded;
                yield AgentResponseUpdate::content_update(&agent_id, "Maximum iteration depth reached. Please continue in a new message.");
                yield AgentResponseUpdate::message_complete(&agent_id, Some(state.content.clone()), Some(state.reasoning.clone()));
            }
            if state.status == LoopStatus::Completed {
                yield AgentResponseUpdate::message_complete(&agent_id, Some(state.content.clone()), Some(state.reasoning.clone()));
            }
            let mut metadata = Metadata::new();
            metadata.insert("totalCost".into(), serde_json::json!(state.total_cost));
            metadata.insert("totalPromptTokens".into(), serde_json::json!(state.total_prompt_tokens));
            metadata.insert("totalCompletionTokens".into(), serde_json::json!(state.total_completion_tokens));
            metadata.insert("totalCachedTokens".into(), serde_json::json!(state.total_cached_tokens));
            metadata.insert("status".into(), serde_json::json!(format!("{:?}", state.status)));
            yield AgentResponseUpdate::loop_complete(
                &agent_id, Some(format!("Completed after {} iterations", state.iteration)), Some(metadata),
            );
        })
    }
}

struct AbortTimer(tokio::task::JoinHandle<()>);
impl Drop for AbortTimer {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn message_start(
    agent_id: &str,
    context: &AgentRunContext,
    iteration: usize,
    user_message_id: Option<uuid::Uuid>,
) -> AgentResponseUpdate {
    let mut metadata = BTreeMap::new();
    metadata.insert("chatId".into(), serde_json::json!(context.chat_id));
    metadata.insert("projectId".into(), serde_json::json!(context.project_id));
    metadata.insert("iteration".into(), serde_json::json!(iteration));
    if let Some(id) = user_message_id {
        metadata.insert("userMessageId".into(), serde_json::json!(id));
    }
    AgentResponseUpdate::message_start(agent_id, Some(metadata))
}

fn is_terminal(status: LoopStatus) -> bool {
    matches!(
        status,
        LoopStatus::Completed
            | LoopStatus::Error
            | LoopStatus::Cancelled
            | LoopStatus::Timeout
            | LoopStatus::MaxToolCallsExceeded
            | LoopStatus::MaxDepthExceeded
    )
}

fn flush_costs(state: &mut LoopState, context: &mut AgentRunContext) {
    state.accumulate_totals();
    context.total_cost = state.total_cost;
    context.total_prompt_tokens = state.total_prompt_tokens;
    context.total_completion_tokens = state.total_completion_tokens;
    context.total_cached_tokens = state.total_cached_tokens;
}

fn slot_key(state: &LoopState, call: &AgentToolCall) -> String {
    if !call.id.is_empty() {
        return format!("{}:{}", call.index, call.id);
    }
    let pending = format!("{}:__pending", call.index);
    if state.tool_call_builders.contains_key(&pending) {
        return pending;
    }
    state
        .tool_call_builders
        .keys()
        .find(|key| key.starts_with(&format!("{}:", call.index)))
        .cloned()
        .unwrap_or(pending)
}

pub fn is_transient_streaming_error(error: &AgentError) -> bool {
    if error.is_transient() || matches!(error.http_status, Some(500)) {
        return true;
    }
    let message = error.message.to_lowercase();
    [
        "429",
        "500",
        "502",
        "503",
        "504",
        "rate limit",
        "rate_limit",
        "overloaded",
        "too many requests",
        "server_error",
        "temporarily unavailable",
        "upstream error",
        "request rate",
        "network error",
        "connection reset",
        "connection closed",
        "connection refused",
        "response ended prematurely",
        "responseended",
        "ended prematurely",
        "timed out",
        "timeout",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

pub fn streaming_retry_delay_ms(error: &AgentError, attempt: u32) -> u64 {
    if let Some(delay) = error.retry_after() {
        let capped = delay.min(Duration::from_secs(
            defaults::resilience::streaming::MAX_RETRY_AFTER_SECONDS,
        ));
        if !capped.is_zero() {
            return capped.as_millis() as u64;
        }
    }
    let base = (defaults::resilience::streaming::INITIAL_DELAY_MS as f64
        * defaults::resilience::streaming::BACKOFF_MULTIPLIER
            .powi(attempt.saturating_sub(1) as i32))
    .min(defaults::resilience::streaming::MAX_DELAY_MS as f64);
    let jitter = base
        * defaults::resilience::streaming::JITTER_FACTOR
        * (rand::thread_rng().gen::<f64>() * 2.0 - 1.0);
    (base + jitter).max(100.0) as u64
}

pub fn extract_user_facing_reason(error: &AgentError) -> String {
    if error.http_status == Some(429) || error.kind == ErrorKind::RateLimit {
        return "High demand".into();
    }
    if error.kind == ErrorKind::Timeout {
        return "Provider streaming timed out".into();
    }
    let message = error.message.to_lowercase();
    if ["rate limit", "429", "too many requests", "request rate"]
        .iter()
        .any(|v| message.contains(v))
    {
        "High demand".into()
    } else if [
        "network",
        "connection",
        "response ended",
        "ended prematurely",
    ]
    .iter()
    .any(|v| message.contains(v))
    {
        "Connection lost".into()
    } else {
        "Temporary interruption".into()
    }
}

pub fn provider_auth_message(error: &AgentError) -> String {
    let status = error
        .http_status
        .map(|status| format!("HTTP {status}"))
        .unwrap_or_else(|| "Authentication failed".into());
    let detail = error
        .message
        .strip_prefix("Provider authentication failed: ")
        .or_else(|| error.message.strip_prefix("Provider returned "))
        .unwrap_or(&error.message)
        .trim();
    if detail.is_empty() {
        format!("{status}: the inference endpoint rejected the request.")
    } else {
        format!("{status}: {detail}")
    }
}

pub fn compute_batch_hash(calls: &[AgentToolCall]) -> String {
    let mut parts = calls
        .iter()
        .map(|call| {
            let arguments = if call.function.arguments.trim().is_empty() {
                "{}".into()
            } else {
                serde_json::from_str::<serde_json::Value>(&call.function.arguments)
                    .ok()
                    .and_then(|value| serde_json::to_string(&value).ok())
                    .unwrap_or_else(|| call.function.arguments.clone())
            };
            format!("{}:{arguments}", call.function.name)
        })
        .collect::<Vec<_>>();
    parts.sort();
    let digest = Sha256::digest(parts.join("|").as_bytes());
    format!("{digest:x}")[..16].to_owned()
}
