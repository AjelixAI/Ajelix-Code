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
    /// Optional TURN cap. `None` = no turn limit.
    ///
    /// Turn caps cannot distinguish "stuck" from "thorough", so they truncate
    /// thorough work and report it as COMPLETED — a subagent capped at 40 turns
    /// stopped mid-task and the parent believed the work was done. The guards
    /// that target real pathologies live elsewhere: consecutive identical tool
    /// calls, empty responses, and the wall-clock timeout.
    pub max_depth: Option<usize>,
    pub max_consecutive_tool_calls: usize,
    pub timeout: Duration,
    pub streaming_max_retries: u32,
    pub max_empty_responses: u32,
}

impl Default for AgentLoopOptions {
    fn default() -> Self {
        Self {
            max_depth: None,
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

            let mut length_recoveries = 0_u32;
            let mut reasoning_only_turns = 0_u32;
            let mut last_compacted_iteration: Option<usize> = None;
            const MAX_REASONING_ONLY_TURNS: u32 = 3;
            const MAX_LENGTH_RECOVERIES: u32 = 3;
            const MAX_CONTEXT_PRUNES_PER_TURN: u32 = 3;
            const MID_LOOP_COMPACT_COOLDOWN_TURNS: usize = 5;

            'loop_iterations: while !is_terminal(state.status)
                && this.options.max_depth.is_none_or(|cap| state.iteration < cap) {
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
                    let early_steered = context.drain_steering();
                    if !early_steered.is_empty() {
                        if let Some(stop) = &context.steering {
                            stop.clear();
                        }
                        for steering in early_steered {
                            message_list.push(AgentMessage::user(steering));
                        }
                    } else if context
                        .steering
                        .as_ref()
                        .is_some_and(|stop| stop.is_requested())
                    {
                        state.status = LoopStatus::Completed;
                        break;
                    }
                    // Structured mid-loop checkpoint compaction for marathon
                    // single-prompt runs: only fires when history crosses 75%
                    // of the context window (with a 5-turn cooldown), so normal
                    // runs keep 100% KV prefix stability while 60-150 turn runs
                    // fold cleanly from 75% -> ~30% with full structured memory.
                    let cooldown_ok = last_compacted_iteration
                        .is_none_or(|prev| state.iteration.saturating_sub(prev) >= MID_LOOP_COMPACT_COOLDOWN_TURNS);
                    if cooldown_ok && context.max_context_tokens > 0 {
                        let trigger_tokens = crate::memory::effective_compaction_trigger(
                            context.max_context_tokens as u64,
                            context.auto_compaction_percent,
                        ) as usize;
                        let approx_tokens = estimate_messages_tokens(&message_list) as u64;
                        if approx_tokens as usize > trigger_tokens {
                            yield AgentResponseUpdate::checkpoint_phase(
                                &agent_id,
                                "start",
                                "Compacting context…",
                                approx_tokens,
                                None,
                                None,
                            );
                            let did_compact = if compact_mid_loop_checkpoint(
                                &mut message_list,
                                this.provider.as_ref(),
                                &context,
                                &loop_token,
                            )
                            .await
                            {
                                last_compacted_iteration = Some(state.iteration);
                                true
                            } else if prune_messages_for_overflow(&mut message_list, 0) {
                                last_compacted_iteration = Some(state.iteration);
                                true
                            } else {
                                false
                            };
                            if did_compact {
                                if let Some(set) = crate::fs_read_set::read_set_from(&context.state)
                                {
                                    set.clear_windows();
                                }
                            }
                            let after_tokens = estimate_messages_tokens(&message_list) as u64;
                            yield AgentResponseUpdate::checkpoint_phase(
                                &agent_id,
                                "done",
                                "Context compacted.",
                                approx_tokens,
                                Some(after_tokens),
                                Some(did_compact),
                            );
                        }
                    }
                    state.reset();
                    yield message_start(&agent_id, &context, state.iteration, user_message_id);
                }

                let max_attempts = this.options.streaming_max_retries + 1;
                let mut attempt = 1_u32;
                let mut context_prunes = 0_u32;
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
                        // Reactive mid-loop context overflow recovery: when a long
                        // multi-tool run crosses the provider's context limit,
                        // compact older tool outputs / turn groups in-place and
                        // immediately retry instead of aborting the session.
                        if is_context_length_error(&error)
                            && context_prunes < MAX_CONTEXT_PRUNES_PER_TURN
                            && prune_messages_for_overflow(&mut message_list, context_prunes)
                        {
                            if let Some(set) = crate::fs_read_set::read_set_from(&context.state) {
                                set.clear_windows();
                            }
                            context_prunes += 1;
                            let reason =
                                "Context limit reached — compacting earlier tool outputs".to_owned();
                            if content_written {
                                yield AgentResponseUpdate::stream_reset(&agent_id, reason.clone());
                            }
                            yield AgentResponseUpdate::retrying(
                                &agent_id,
                                context_prunes,
                                MAX_CONTEXT_PRUNES_PER_TURN,
                                250,
                                &reason,
                            );
                            continue 'attempts;
                        }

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
                        } else if error.http_status == Some(402) {
                            provider_quota_message(&error)
                        } else if matches!(error.http_status, Some(401 | 403)) {
                            provider_auth_message(&error)
                        } else if error.http_status == Some(429) {
                            provider_rate_limit_message(&error)
                        } else if transient {
                            "Temporarily unavailable. Please try again in a moment.".into()
                        } else {
                            concise_provider_error(&error)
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
                let truncated_check = matches!(
                    state.finish_reason.as_deref(),
                    Some("length" | "max_tokens")
                );
                if state.tool_calls.is_empty()
                    && !truncated_check
                    && state.content.contains("</tool_call>")
                {
                    if let Some((cleaned_content, recovered)) =
                        recover_inline_xml_tool_calls(&state.content, &this.tools)
                    {
                        state.content = cleaned_content;
                        state.tool_calls = recovered;
                    }
                }
                let iter_prompt_tokens = state.iteration_prompt_tokens;
                let iter_completion_tokens = state.iteration_completion_tokens;
                let iter_cached_tokens = state.iteration_cached_tokens;
                let iter_cost = state.iteration_cost;
                flush_costs(&mut state, &mut context);
                if matches!(state.status, LoopStatus::Error | LoopStatus::Timeout | LoopStatus::Cancelled) { break; }

                // Output truncation recovery: if the provider hit max_tokens
                // (`length` / `max_tokens`), never silently mark the turn complete
                // or execute half-streamed tool JSON. Tell the model explicitly so
                // it splits oversized edits or continues seamlessly.
                let truncated_by_length = matches!(
                    state.finish_reason.as_deref(),
                    Some("length" | "max_tokens")
                );
                if truncated_by_length && length_recoveries < MAX_LENGTH_RECOVERIES {
                    length_recoveries += 1;
                    if !state.tool_calls.is_empty() {
                        let names = state
                            .tool_calls
                            .iter()
                            .map(|c| c.function.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        if !state.content.is_empty() {
                            let mut partial = AgentMessage::assistant(state.content.clone());
                            partial.model =
                                (!context.model.is_empty()).then(|| context.model.clone());
                            message_list.push(partial);
                        }
                        message_list.push(AgentMessage::user(format!(
                            "[System: Your previous response hit the max_tokens output limit while generating tool call(s) ({names}), so the truncated call was NOT executed. Re-emit the change using smaller incremental edits (e.g. edit_file or smaller apply_patch hunks).]"
                        )));
                        state.status = LoopStatus::Continue;
                        state.iteration += 1;
                        continue 'loop_iterations;
                    } else if !state.content.is_empty() {
                        let mut partial = AgentMessage::assistant(state.content.clone());
                        partial.model =
                            (!context.model.is_empty()).then(|| context.model.clone());
                        message_list.push(partial);
                        message_list.push(AgentMessage::user(
                            "[System: Your previous response was truncated at the max_tokens limit. Continue directly from where you stopped without repeating earlier text.]",
                        ));
                        state.status = LoopStatus::Continue;
                        state.iteration += 1;
                        continue 'loop_iterations;
                    } else if !state.reasoning.is_empty() {
                        // Reasoning-only truncation: the model spent the entire
                        // max_tokens budget thinking before emitting a tool call
                        // or answer. Nudge it directly instead of appending an
                        // empty assistant turn.
                        message_list.push(AgentMessage::user(
                            "[System: Your previous response hit the max_tokens limit while thinking before emitting a tool call or final answer. Keep your reasoning brief and emit your next tool call or final answer immediately.]",
                        ));
                        state.status = LoopStatus::Continue;
                        state.iteration += 1;
                        continue 'loop_iterations;
                    }
                }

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


                    for call in &calls {
                        yield AgentResponseUpdate::tool_call_start(&agent_id, &call.id, &call.function.name);
                        yield AgentResponseUpdate::tool_call_executing(
                            &agent_id, &call.id, &call.function.name, &call.function.arguments,
                        );
                    }
                    // The repetition guard runs AFTER execution, not before it,
                    // because it needs the results. Counting identical requests
                    // alone called legitimate polling a loop: `job_output({"id":
                    // "job-1"})` has the same arguments every time while its
                    // output grows. See compute_batch_hash.


                    let (done_tx, mut done_rx) =
                        tokio::sync::mpsc::unbounded_channel::<crate::tools::ToolExecution>();
                    let mut emitted_ids = std::collections::HashSet::<String>::new();
                    let batch_outcome = {
                        let exec_fut = this.executor.execute_calls_streaming(
                            &calls,
                            &context,
                            &loop_token,
                            Some(done_tx),
                        );
                        tokio::pin!(exec_fut);
                        loop {
                            tokio::select! {
                                biased;
                                Some(execution) = done_rx.recv() => {
                                    let call = &execution.call;
                                    let result = &execution.result;
                                    emitted_ids.insert(call.id.clone());
                                    yield AgentResponseUpdate::tool_call_complete_with(
                                        &agent_id, &call.id, &call.function.name, &result.output,
                                        result.is_error, result.content_parts.clone(),
                                        result.metadata.as_ref().map(|m| {
                                            m.iter()
                                                .map(|(k, v)| (k.clone(), v.clone()))
                                                .collect()
                                        }),
                                    );
                                }
                                res = &mut exec_fut => break res,
                            }
                        }
                    };
                    while let Ok(execution) = done_rx.try_recv() {
                        let call = &execution.call;
                        if emitted_ids.insert(call.id.clone()) {
                            let result = &execution.result;
                            yield AgentResponseUpdate::tool_call_complete_with(
                                &agent_id, &call.id, &call.function.name, &result.output,
                                result.is_error, result.content_parts.clone(),
                                result.metadata.as_ref().map(|m| {
                                    m.iter()
                                        .map(|(k, v)| (k.clone(), v.clone()))
                                        .collect()
                                }),
                            );
                        }
                    }

                    match batch_outcome {
                        Ok(executions) => {
                            // Hash before the loop below consumes `executions`:
                            // the guard needs the results, and they are moved
                            // into the transcript as they are yielded.
                            let progress_hash = compute_batch_hash(&calls, &executions);
                            let all_errored = !executions.is_empty()
                                && executions.iter().all(|e| e.result.is_error);
                            for execution in executions {
                                let call = &execution.call;
                                let result = &execution.result;
                                message_list.push(execution.message.clone());
                                // Safety fallback if any execution wasn't already streamed live.
                                if emitted_ids.insert(call.id.clone()) {
                                    yield AgentResponseUpdate::tool_call_complete_with(
                                        &agent_id, &call.id, &call.function.name, &result.output,
                                        result.is_error, result.content_parts.clone(),
                                        result.metadata.as_ref().map(|m| {
                                            m.iter()
                                                .map(|(k, v)| (k.clone(), v.clone()))
                                                .collect()
                                        }),
                                    );
                                }
                                state.executed_tools.push(execution.record);
                            }

                            // Decide whether this batch made progress. Identical
                            // results for identical requests mean the agent is
                            // stuck; changing results mean it is still moving,
                            // even when the request was byte-identical.
                            let append_nudge_to_last = |msgs: &mut Vec<AgentMessage>, nudge: String| {
                                if let Some(last_msg) = msgs.last_mut() {
                                    match &mut last_msg.content {
                                        Some(crate::message::AgentContent::Text(t)) => {
                                            t.push_str(&nudge);
                                        }
                                        Some(crate::message::AgentContent::Parts(parts)) => {
                                            parts.push(crate::message::AgentContentPart::text(nudge));
                                        }
                                        None => {
                                            last_msg.content =
                                                Some(crate::message::AgentContent::Text(nudge));
                                        }
                                    }
                                }
                            };

                            if state.last_tool_call_hash.as_deref() == Some(progress_hash.as_str()) {
                                state.consecutive_tool_count += 1;
                                if state.consecutive_tool_count >= this.options.max_consecutive_tool_calls {
                                    yield AgentResponseUpdate::content_update(&agent_id, format!(
                                        "The same tool call(s) were repeated {} times with no change in result. Breaking to prevent an infinite loop.",
                                        this.options.max_consecutive_tool_calls,
                                    ));
                                    yield AgentResponseUpdate::tool_calls_end(&agent_id, Some("consecutive_limit".into()));
                                    state.status = LoopStatus::MaxToolCallsExceeded;
                                    break 'loop_iterations;
                                }
                                // Warn ONE strike before `max_consecutive_tool_calls`
                                // (e.g. on strike 2 of 3) so the model actually sees
                                // the warning and alters its arguments instead of
                                // hitting the hard loop breaker unwarned.
                                if state.consecutive_tool_count + 1
                                    == this.options.max_consecutive_tool_calls
                                {
                                    append_nudge_to_last(
                                        &mut message_list,
                                        "\n\n[Harness warning: You just repeated the exact same tool call and received the identical result. Repeating the same arguments once more will stop this run. Pivot strategy now: inspect the exact error, write a small script, or use a different tool/arguments instead of retrying the same call.]".to_owned(),
                                    );
                                }
                                if all_errored {
                                    state.consecutive_error_turns += 1;
                                } else {
                                    state.consecutive_error_turns = 0;
                                }
                            } else {
                                state.consecutive_tool_count = 1;
                                state.last_tool_call_hash = Some(progress_hash);
                                if all_errored {
                                    state.consecutive_error_turns += 1;
                                    if state.consecutive_error_turns % 2 == 0 {
                                        append_nudge_to_last(
                                            &mut message_list,
                                            format!(
                                                "\n\n[Harness notice: {} consecutive turns had all tool calls fail. Step back, re-read the exact error and relevant file lines, and verify your assumptions before retrying.]",
                                                state.consecutive_error_turns
                                            ),
                                        );
                                    }
                                } else {
                                    state.consecutive_error_turns = 0;
                                }
                            }
                            // STEERING: a message queued for THIS run is appended
                            // to the live conversation as a user turn, clearing any
                            // `SteeringStop` flag so the loop continues and answers it.
                            let steered = context.drain_steering();
                            if !steered.is_empty() {
                                if let Some(stop) = &context.steering {
                                    stop.clear();
                                }
                            }
                            yield AgentResponseUpdate::tool_calls_end(&agent_id, None);
                            let mut turn_update = AgentResponseUpdate::turn_complete_with_usage(
                                &agent_id,
                                state.iteration,
                                iter_prompt_tokens,
                                iter_completion_tokens,
                                iter_cached_tokens,
                                iter_cost,
                            );
                            if !steered.is_empty() {
                                turn_update
                                    .metadata
                                    .get_or_insert_with(Metadata::new)
                                    .insert("steeredMessages".into(), serde_json::json!(steered));
                            }
                            yield turn_update;
                            for steering in steered {
                                message_list.push(AgentMessage::user(steering));
                            }

                            // ASYNC RESULTS: work that finished while we were
                            // busy. Delivered as a clearly tagged user-role
                            // system update (never an orphan `role: "tool"`
                            // message without a matching `assistant.tool_calls`,
                            // which strict OpenAI/Anthropic gateways reject with 400).
                            if let Some(results) = context
                                .state
                                .get_cloned::<crate::injection::AsyncResults>(
                                    crate::injection::ASYNC_RESULTS_KEY,
                                )
                            {
                                for summary in results.drain() {
                                    message_list.push(AgentMessage::user(format!(
                                        "[Background job update]\n{summary}"
                                    )));
                                }
                            }
                            reasoning_only_turns = 0;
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
                    let steered = context.drain_steering();
                    if !steered.is_empty() {
                        if let Some(stop) = &context.steering {
                            stop.clear();
                        }
                        let mut assistant = AgentMessage::assistant(state.content.clone());
                        if !state.reasoning.is_empty() {
                            assistant.reasoning = Some(state.reasoning.clone());
                        }
                        assistant.model = (!context.model.is_empty()).then(|| context.model.clone());
                        message_list.push(assistant);
                        let mut turn_update = AgentResponseUpdate::turn_complete_with_usage(
                            &agent_id,
                            state.iteration,
                            iter_prompt_tokens,
                            iter_completion_tokens,
                            iter_cached_tokens,
                            iter_cost,
                        );
                        turn_update
                            .metadata
                            .get_or_insert_with(Metadata::new)
                            .insert("steeredMessages".into(), serde_json::json!(steered));
                        yield turn_update;
                        for s in steered {
                            message_list.push(AgentMessage::user(s));
                        }
                        state.status = LoopStatus::Continue;
                    } else {
                        state.status = LoopStatus::Completed;
                    }
                } else if !state.reasoning.is_empty() {
                    let steered = context.drain_steering();
                    if !steered.is_empty() {
                        if let Some(stop) = &context.steering {
                            stop.clear();
                        }
                        let mut assistant = AgentMessage::assistant(String::new());
                        assistant.content = None;
                        assistant.reasoning = Some(state.reasoning.clone());
                        assistant.model = (!context.model.is_empty()).then(|| context.model.clone());
                        message_list.push(assistant);
                        let mut turn_update = AgentResponseUpdate::turn_complete_with_usage(
                            &agent_id,
                            state.iteration,
                            iter_prompt_tokens,
                            iter_completion_tokens,
                            iter_cached_tokens,
                            iter_cost,
                        );
                        turn_update
                            .metadata
                            .get_or_insert_with(Metadata::new)
                            .insert("steeredMessages".into(), serde_json::json!(steered));
                        yield turn_update;
                        for s in steered {
                            message_list.push(AgentMessage::user(s));
                        }
                        reasoning_only_turns = 0;
                        state.status = LoopStatus::Continue;
                    } else {
                        reasoning_only_turns += 1;
                        if reasoning_only_turns >= MAX_REASONING_ONLY_TURNS {
                            state.status = LoopStatus::Completed;
                        } else {
                            message_list.push(AgentMessage::user(
                                "[System: You produced internal reasoning without a tool call or visible reply. Emit your next tool call or final answer now.]",
                            ));
                            state.status = LoopStatus::Continue;
                        }
                    }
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

            // Only reachable when a cap was explicitly set. Reported as
            // INCOMPLETE, never as a completed run.
            if this.options.max_depth.is_some_and(|cap| state.iteration >= cap)
                && state.status != LoopStatus::Completed
            {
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

fn clean_provider_error_text(raw: &str) -> String {
    let mut text = raw.trim();
    if let Some(rest) = text.strip_prefix("Provider authentication failed:") {
        text = rest.trim();
    } else if let Some(rest) = text.strip_prefix("Provider returned ") {
        if let Some((_, after_colon)) = rest.split_once(':') {
            text = after_colon.trim();
        }
    }
    if text.starts_with('{') || text.starts_with('[') {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
            let extracted = value
                .get("error")
                .and_then(|err| {
                    err.get("message")
                        .and_then(serde_json::Value::as_str)
                        .or_else(|| err.as_str())
                })
                .or_else(|| value.get("message").and_then(serde_json::Value::as_str))
                .or_else(|| value.get("detail").and_then(serde_json::Value::as_str))
                .or_else(|| value.get("title").and_then(serde_json::Value::as_str));
            if let Some(msg) = extracted.map(str::trim).filter(|msg| !msg.is_empty()) {
                return msg.to_owned();
            }
        }
        return String::new();
    }
    text.to_owned()
}

pub fn provider_quota_message(error: &AgentError) -> String {
    let detail = clean_provider_error_text(&error.message);
    if detail.is_empty() {
        "Plan or billing limit reached. Check your Ajelix Cloud account in Console.".into()
    } else {
        detail
    }
}

pub fn provider_rate_limit_message(error: &AgentError) -> String {
    let detail = clean_provider_error_text(&error.message);
    if detail.is_empty() {
        "Rate limit reached. Please wait a moment and try again.".into()
    } else {
        detail
    }
}

pub fn provider_auth_message(error: &AgentError) -> String {
    let detail = clean_provider_error_text(&error.message);
    if error.http_status == Some(403) {
        if !detail.is_empty() {
            return detail;
        }
        return "Access denied by the model provider. Check your account or API key.".into();
    }
    if detail.is_empty() {
        "Authentication failed. Please sign in again or check your API key.".into()
    } else {
        detail
    }
}

/// Hash of what a batch asked for AND what came back.
///
/// Hashing the request alone was wrong. Two legitimate patterns look identical
/// when you only see the request:
///
///   * re-reading a file after editing it -- the arguments match, the content
///     is new
///   * polling a background job with `job_output {"id": "job-1"}` -- the
///     arguments are constant for the whole build, the output grows
///
/// Both were counted as repetitions and terminated. Including the result means
/// the guard only fires when the agent asks the same thing and learns nothing
/// new, which is what a stuck loop actually looks like. This mirrors the
/// mutation-aware rule in the preflight defect catalogue (D3).
pub fn compute_batch_hash(
    calls: &[AgentToolCall],
    executions: &[crate::tools::ToolExecution],
) -> String {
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
            // Pair the result by call id: a batch may complete in a different
            // order than it was requested.
            let result = executions
                .iter()
                .find(|execution| execution.call.id == call.id)
                .map(|execution| {
                    let flag = if execution.result.is_error { "E" } else { "O" };
                    format!("{flag}:{}", execution.result.output)
                })
                .unwrap_or_else(|| "?".into());
            format!("{}:{arguments}>{result}", call.function.name)
        })
        .collect::<Vec<_>>();
    parts.sort();
    let digest = Sha256::digest(parts.join("|").as_bytes());
    format!("{digest:x}")[..16].to_owned()
}

/// Detect provider errors caused by exceeding the model's context window.
pub fn is_context_length_error(error: &AgentError) -> bool {
    let msg = error.message.to_lowercase();
    [
        "context_length_exceeded",
        "maximum context length",
        "prompt is too long",
        "input is too long",
        "exceeds the context window",
        "context window exceeded",
        "too many tokens",
        "request too large",
        "max_prompt_tokens",
        "token limit exceeded",
        "maximum prompt length",
    ]
    .iter()
    .any(|needle| msg.contains(needle))
}

fn concise_provider_error(error: &AgentError) -> String {
    let cleaned = clean_provider_error_text(&error.message);
    let collapsed = cleaned
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.is_empty() {
        return "Something went wrong. Please try again.".into();
    }
    let clipped: String = collapsed.chars().take(220).collect();
    if clipped.len() < collapsed.len() {
        format!("{clipped}…")
    } else {
        clipped
    }
}

fn truncate_str_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn estimate_message_tokens(m: &AgentMessage) -> usize {
    let content_len = m.content_as_display_text().map(|s| s.len()).unwrap_or(0);
    let reasoning_len = m.reasoning.as_deref().map(str::len).unwrap_or(0);
    let calls_len: usize = m
        .tool_calls
        .as_ref()
        .map(|calls| {
            calls
                .iter()
                .map(|c| c.function.name.len() + c.function.arguments.len() + 24)
                .sum()
        })
        .unwrap_or(0);
    (content_len + reasoning_len + calls_len) / 4 + 16
}

fn estimate_messages_tokens(messages: &[AgentMessage]) -> usize {
    messages.iter().map(estimate_message_tokens).sum()
}

/// Group messages into atomic slices so an `assistant(tool_calls)` message and
/// all of its `role: "tool"` replies are never split apart during compaction.
fn partition_atomic_groups(messages: &[AgentMessage]) -> Vec<std::ops::Range<usize>> {
    let mut groups = Vec::new();
    let mut i = 0;
    while i < messages.len() {
        let start = i;
        let has_calls = messages[i].role == "assistant"
            && messages[i]
                .tool_calls
                .as_ref()
                .is_some_and(|c| !c.is_empty());
        i += 1;
        if has_calls {
            while i < messages.len() && messages[i].role == "tool" {
                i += 1;
            }
        }
        groups.push(start..i);
    }
    groups
}

/// Build a deterministic fallback ledger from compacted middle messages so
/// mid-loop compaction never fails even if the summarizer LLM call errors.
fn deterministic_mid_loop_ledger(middle: &[AgentMessage]) -> String {
    let mut actions = Vec::new();
    for m in middle {
        if let Some(calls) = m.tool_calls.as_ref() {
            for c in calls {
                let preview = truncate_str_chars(&c.function.arguments, 140);
                actions.push(format!("- {}({})", c.function.name, preview));
            }
        }
        if m.role == "assistant" {
            if let Some(text) = m.content_as_display_text() {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    actions.push(format!("- Assistant: {}", truncate_str_chars(trimmed, 200)));
                }
            }
        }
    }
    if actions.len() > 60 {
        let omitted = actions.len() - 60;
        let tail = actions.split_off(omitted);
        actions = vec![format!("(... {omitted} earlier actions omitted ...)")];
        actions.extend(tail);
    }
    format!(
        "[MID-RUN CHECKPOINT — earlier tool steps compacted to stay within context budget]\n\
         ===RECENT_ACTIONS_LEDGER===\n{}\n\
         Continue directly from the current state below without redoing completed work.",
        actions.join("\n")
    )
}

/// Fold older middle execution groups into a single structured rolling
/// checkpoint while preserving:
///   1. System prompt + original user task prompt (immutable contract)
///   2. Most recent ~25% of context budget (minimum 4 atomic groups) verbatim
///   3. Atomic `assistant(tool_calls)` -> `tool` pairing (zero orphaned calls)
async fn compact_mid_loop_checkpoint(
    messages: &mut Vec<AgentMessage>,
    provider: &dyn AIProvider,
    context: &AgentRunContext,
    cancellation: &CancellationToken,
) -> bool {
    // Keep system prompt + first user task message as the immutable head.
    let mut head_end = 0;
    while head_end < messages.len() && messages[head_end].role == "system" {
        head_end += 1;
    }
    if head_end < messages.len() && messages[head_end].role == "user" {
        head_end += 1;
    }
    if messages.len() <= head_end + 6 {
        return false;
    }

    let groups = partition_atomic_groups(&messages[head_end..]);
    if groups.len() <= 5 {
        return false;
    }

    // Protect recent groups up to ~25% of max_context_tokens (at least 4 groups).
    let tail_budget = (context.max_context_tokens / 4).max(12_000);
    let mut tail_tokens = 0usize;
    let mut protect_group_start = groups.len();
    for g_idx in (0..groups.len()).rev() {
        let range = &groups[g_idx];
        let g_tokens: usize = messages[head_end + range.start..head_end + range.end]
            .iter()
            .map(estimate_message_tokens)
            .sum();
        let kept_groups = groups.len() - protect_group_start;
        if kept_groups >= 4 && tail_tokens + g_tokens > tail_budget {
            break;
        }
        tail_tokens += g_tokens;
        protect_group_start = g_idx;
    }
    if protect_group_start < 2 {
        return false;
    }

    let middle_start = head_end;
    let middle_end = head_end + groups[protect_group_start].start;
    let middle = &messages[middle_start..middle_end];
    if middle.is_empty() {
        return false;
    }

    // Build bounded transcript (max ~24 KiB) for the summarizer call.
    let mut transcript = String::new();
    for m in middle {
        if transcript.len() >= 24_000 {
            transcript.push_str("\n...[transcript truncated]...\n");
            break;
        }
        if m.role == "assistant" {
            if let Some(calls) = m.tool_calls.as_ref() {
                for c in calls {
                    transcript.push_str(&format!(
                        "CALL {}: {}\n",
                        c.function.name,
                        truncate_str_chars(&c.function.arguments, 220)
                    ));
                }
            }
            if let Some(text) = m.content_as_display_text() {
                let t = text.trim();
                if !t.is_empty() {
                    transcript.push_str(&format!("ASSISTANT: {}\n", truncate_str_chars(t, 400)));
                }
            }
        } else if m.role == "tool" {
            let name = m.name.as_deref().unwrap_or("tool");
            let text = m.content_as_display_text().unwrap_or_default();
            transcript.push_str(&format!(
                "RESULT {}: {}\n",
                name,
                truncate_str_chars(text.trim(), 320)
            ));
        } else if m.role == "user" {
            let text = m.content_as_display_text().unwrap_or_default();
            transcript.push_str(&format!("USER: {}\n", truncate_str_chars(text.trim(), 320)));
        }
    }

    let summary_prompt = concat!(
        "Produce a concise, factual MID-RUN CHECKPOINT of the engineering work completed so far.\n",
        "Preserve exact file paths, symbol names, commands run, test outcomes, errors resolved, and remaining work.\n",
        "Use these exact headings:\n",
        "===PROGRESS===\n===FILES_MODIFIED===\n===COMMANDS_AND_RESULTS===\n===OPEN_ISSUES_AND_NEXT_STEPS==="
    );
    let mut sum_ctx = context.clone();
    sum_ctx.current_agent_id = None;
    sum_ctx.allowed_tools = None;
    sum_ctx.run_tools = None;
    sum_ctx.temperature = None;
    sum_ctx.max_output_tokens = Some(2_048);

    let req = vec![
        AgentMessage::system(summary_prompt),
        AgentMessage::user(format!(
            "Summarize these completed steps into a concise mid-run checkpoint:\n\n{transcript}"
        )),
    ];

    let checkpoint_text = match tokio::time::timeout(
        Duration::from_secs(30),
        provider.send_message(req, sum_ctx, cancellation.clone()),
    )
    .await
    {
        Ok(Ok(resp)) if !resp.content.trim().is_empty() => format!(
            "[MID-RUN CHECKPOINT — earlier tool steps compacted to stay within context budget]\n{}\n\n\
             Continue directly from the current state below without redoing completed work.",
            resp.content.trim()
        ),
        _ => deterministic_mid_loop_ledger(middle),
    };

    let mut rebuilt = Vec::with_capacity(head_end + 1 + (messages.len() - middle_end));
    rebuilt.extend(messages[..head_end].iter().cloned());
    rebuilt.push(AgentMessage::user(checkpoint_text));
    rebuilt.extend(messages[middle_end..].iter().cloned());
    *messages = rebuilt;
    true
}

/// Progressively shrink `messages` in-place when a long tool run overflows
/// the provider's context window mid-loop.
///
/// Invariant: NEVER breaks an `assistant(tool_calls)` -> `tool` result pair,
/// and ALWAYS keeps the system prompt (index 0) and the most recent turns.
pub fn prune_messages_for_overflow(messages: &mut Vec<AgentMessage>, level: u32) -> bool {
    if messages.len() <= 2 {
        return false;
    }

    match level {
        0 => {
            // Level 0: shrink large older tool results (> 400 chars), leaving the
            // most recent 6 messages untouched.
            let protect_from = messages.len().saturating_sub(6);
            let mut changed = false;
            for msg in messages.iter_mut().take(protect_from) {
                if msg.role == "tool" {
                    if let Some(text) = msg.content.as_ref().and_then(|c| c.as_str()) {
                        let total = text.chars().count();
                        if total > 400 {
                            let head = truncate_str_chars(text, 200);
                            msg.content = Some(crate::message::AgentContent::Text(format!(
                                "{head}\n...[earlier tool output compacted from {total} chars due to context limit]"
                            )));
                            changed = true;
                        }
                    }
                }
            }
            if changed {
                return true;
            }
            // Fall through to level 1 if level 0 had nothing large enough to shrink.
            prune_messages_for_overflow(messages, 1)
        }
        1 => {
            // Level 1: strip reasoning from older turns and compact all older
            // tool outputs (leaving the last 4 messages intact).
            let protect_from = messages.len().saturating_sub(4);
            let mut changed = false;
            for msg in messages.iter_mut().take(protect_from) {
                if msg.reasoning.as_deref().is_some_and(|r| !r.is_empty()) {
                    msg.reasoning = None;
                    changed = true;
                }
                if msg.role == "tool" {
                    if let Some(text) = msg.content.as_ref().and_then(|c| c.as_str()) {
                        let total = text.chars().count();
                        if total > 140 {
                            let head = truncate_str_chars(text, 100);
                            msg.content = Some(crate::message::AgentContent::Text(format!(
                                "{head}\n...[compacted from {total} chars]"
                            )));
                            changed = true;
                        }
                    }
                }
            }
            if changed {
                return true;
            }
            prune_messages_for_overflow(messages, 2)
        }
        _ => {
            // Level 2: drop the oldest half of atomic non-system turn groups
            // while keeping assistant(tool_calls) + matching tool rows together.
            let has_system = messages.first().is_some_and(|m| m.role == "system");
            let start = usize::from(has_system);
            let mut groups: Vec<std::ops::Range<usize>> = Vec::new();
            let mut i = start;
            while i < messages.len() {
                let mut end = i + 1;
                if messages[i].role == "assistant"
                    && messages[i]
                        .tool_calls
                        .as_ref()
                        .is_some_and(|calls| !calls.is_empty())
                {
                    while end < messages.len() && messages[end].role == "tool" {
                        end += 1;
                    }
                }
                groups.push(i..end);
                i = end;
            }
            if groups.len() <= 2 {
                return false;
            }
            let drop_groups = (groups.len() / 2).max(1).min(groups.len() - 2);
            let keep_from = groups[drop_groups].start;
            let mut rebuilt = Vec::with_capacity(messages.len() - (keep_from - start) + 1);
            if has_system {
                rebuilt.push(messages[0].clone());
            }
            rebuilt.push(AgentMessage::user(format!(
                "[System: {drop_groups} earlier conversation turn(s) were automatically compacted to fit within the model's context window.]"
            )));
            rebuilt.extend_from_slice(&messages[keep_from..]);
            *messages = rebuilt;
            true
        }
    }
}

#[cfg(test)]
mod resilience_recovery_tests {
    use super::*;
    use crate::provider::ProviderResponseChunk;
    use crate::response::UpdateType;
    use async_trait::async_trait;
    use futures::stream;
    use std::sync::Mutex;

    struct ScriptedProvider {
        turns: Mutex<Vec<std::result::Result<Vec<ProviderResponseChunk>, AgentError>>>,
        seen_messages: Arc<Mutex<Vec<Vec<AgentMessage>>>>,
    }

    #[async_trait]
    impl AIProvider for ScriptedProvider {
        fn provider_name(&self) -> &str {
            "scripted"
        }
        async fn send_message(
            &self,
            _messages: Vec<AgentMessage>,
            _context: AgentRunContext,
            _cancellation: CancellationToken,
        ) -> crate::Result<AgentResponse> {
            Ok(AgentResponse::empty("scripted"))
        }
        async fn send_message_streaming(
            &self,
            messages: Vec<AgentMessage>,
            _context: AgentRunContext,
            _cancellation: CancellationToken,
        ) -> crate::Result<crate::provider::ProviderStream> {
            self.seen_messages.lock().unwrap().push(messages);
            let next = self.turns.lock().unwrap().remove(0);
            match next {
                Ok(chunks) => Ok(Box::pin(stream::iter(chunks.into_iter().map(Ok)))),
                Err(err) => Err(err),
            }
        }
        fn get_tools(&self) -> Vec<crate::tools::ProviderTool> {
            Vec::new()
        }
    }

    #[tokio::test]
    async fn length_truncation_recovers_truncated_tool_call_without_orphaning() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let provider = Arc::new(ScriptedProvider {
            turns: Mutex::new(vec![
                Ok(vec![ProviderResponseChunk {
                    content: Some("Updating file...".into()),
                    tool_calls: Some(vec![AgentToolCall::new(
                        "call_trunc",
                        0,
                        "write_file",
                        r#"{"path":"a.rs","content":"half-written"#,
                    )]),
                    finish_reason: Some("length".into()),
                    ..ProviderResponseChunk::default()
                }]),
                Ok(vec![ProviderResponseChunk {
                    content: Some("Done cleanly in smaller pieces.".into()),
                    finish_reason: Some("stop".into()),
                    ..ProviderResponseChunk::default()
                }]),
            ]),
            seen_messages: seen.clone(),
        });

        let registry = ToolRegistry::new();
        let executor = Arc::new(ToolExecutor::new(registry.clone()));
        let agent_loop = AgentLoop::new(provider, registry, executor);
        let ctx = AgentRunContext {
            model: "test-model".into(),
            ..AgentRunContext::default()
        };
        let resp = agent_loop
            .execute(
                vec![AgentMessage::system("sys"), AgentMessage::user("rewrite file")],
                ctx,
                CancellationToken::new(),
            )
            .await;

        assert!(
            !resp.is_error(),
            "run should recover and succeed: {:?}",
            resp.error_message
        );
        assert!(resp.content.contains("Done cleanly"));

        let recorded = seen.lock().unwrap();
        assert_eq!(recorded.len(), 2, "must run a second recovery turn");
        let second_turn = &recorded[1];
        assert!(
            second_turn.iter().all(|m| m.tool_calls.is_none()),
            "truncated tool_calls must NOT be persisted without tool results"
        );
        assert!(
            second_turn.iter().any(|m| {
                m.content
                    .as_ref()
                    .and_then(|c| c.as_str())
                    .unwrap_or("")
                    .contains("max_tokens")
            }),
            "recovery prompt must explain max_tokens truncation"
        );
    }

    #[tokio::test]
    async fn mid_loop_context_overflow_prunes_old_tool_output_and_succeeds() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let provider = Arc::new(ScriptedProvider {
            turns: Mutex::new(vec![
                Err(AgentError::new(
                    ErrorKind::Provider,
                    "Provider returned 400: maximum context length exceeded",
                )
                .with_status(400)),
                Ok(vec![ProviderResponseChunk {
                    content: Some("Recovered after compaction.".into()),
                    finish_reason: Some("stop".into()),
                    ..ProviderResponseChunk::default()
                }]),
            ]),
            seen_messages: seen.clone(),
        });

        let registry = ToolRegistry::new();
        let executor = Arc::new(ToolExecutor::new(registry.clone()));
        let agent_loop = AgentLoop::new(provider, registry, executor);
        let ctx = AgentRunContext {
            model: "test-model".into(),
            ..AgentRunContext::default()
        };

        let huge_output = "X".repeat(8_000);
        let mut assistant = AgentMessage::assistant("");
        assistant.tool_calls = Some(vec![AgentToolCall::new("c1", 0, "read_file", "{}")]);
        let messages = vec![
            AgentMessage::system("sys"),
            AgentMessage::user("old turn"),
            assistant,
            AgentMessage::tool("c1", "read_file", huge_output),
            AgentMessage::assistant("ok"),
            AgentMessage::user("recent 1"),
            AgentMessage::assistant("ok 1"),
            AgentMessage::user("recent 2"),
            AgentMessage::assistant("ok 2"),
            AgentMessage::user("latest question"),
        ];

        let mut stream = agent_loop.execute_streaming(messages, ctx, CancellationToken::new());
        let mut saw_retry = false;
        let mut final_content = String::new();
        while let Some(u) = stream.next().await {
            if u.kind == UpdateType::RetryingAfterError {
                saw_retry = true;
            }
            if u.kind == UpdateType::Content {
                if let Some(t) = u.content {
                    final_content.push_str(&t);
                }
            }
        }
        assert!(
            saw_retry,
            "must emit RetryingAfterError update during overflow compaction"
        );
        assert!(final_content.contains("Recovered after compaction"));

        let recorded = seen.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        let compacted_tool = recorded[1]
            .iter()
            .find(|m| m.role == "tool")
            .and_then(|m| m.content.as_ref().and_then(|c| c.as_str()))
            .unwrap();
        assert!(
            compacted_tool.len() < 500 && compacted_tool.contains("compacted"),
            "huge older tool output should be compacted: {compacted_tool}"
        );
    }

    #[test]
    fn overflow_group_drop_never_orphans_tool_call_pairs() {
        let mut a1 = AgentMessage::assistant("");
        a1.tool_calls = Some(vec![AgentToolCall::new("c1", 0, "read_file", "{}")]);
        let mut a2 = AgentMessage::assistant("");
        a2.tool_calls = Some(vec![AgentToolCall::new("c2", 0, "read_file", "{}")]);
        let mut msgs = vec![
            AgentMessage::system("sys"),
            AgentMessage::user("u1"),
            a1,
            AgentMessage::tool("c1", "read_file", "short1"),
            AgentMessage::user("u2"),
            a2,
            AgentMessage::tool("c2", "read_file", "short2"),
            AgentMessage::user("u3"),
        ];
        assert!(prune_messages_for_overflow(&mut msgs, 2));
        assert_eq!(msgs[0].role, "system");
        // Verify no tool message appears without a preceding assistant tool_call.
        for (idx, m) in msgs.iter().enumerate() {
            if m.role == "tool" {
                assert!(idx > 0);
                assert!(
                    msgs[idx - 1].role == "assistant" || msgs[idx - 1].role == "tool",
                    "orphaned tool message at index {idx}"
                );
            }
        }
    }

    #[tokio::test]
    async fn second_identical_tool_call_injects_pre_break_warning_so_third_turn_recovers() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let call_bad_1 = AgentToolCall::new("c1", 0, "missing_tool", "{\"x\":1}");
        let call_bad_2 = AgentToolCall::new("c2", 0, "missing_tool", "{\"x\":1}");
        let provider = Arc::new(ScriptedProvider {
            turns: Mutex::new(vec![
                Ok(vec![ProviderResponseChunk {
                    tool_calls: Some(vec![call_bad_1]),
                    finish_reason: Some("tool_calls".into()),
                    ..ProviderResponseChunk::default()
                }]),
                Ok(vec![ProviderResponseChunk {
                    tool_calls: Some(vec![call_bad_2]),
                    finish_reason: Some("tool_calls".into()),
                    ..ProviderResponseChunk::default()
                }]),
                Ok(vec![ProviderResponseChunk {
                    content: Some("Adjusted approach after warning.".into()),
                    finish_reason: Some("stop".into()),
                    ..ProviderResponseChunk::default()
                }]),
            ]),
            seen_messages: seen.clone(),
        });

        let registry = ToolRegistry::new();
        let executor = Arc::new(ToolExecutor::new(registry.clone()));
        let agent_loop = AgentLoop::new(provider, registry, executor);
        let ctx = AgentRunContext {
            model: "test-model".into(),
            ..AgentRunContext::default()
        };

        let mut stream = agent_loop.execute_streaming(
            vec![AgentMessage::user("do it")],
            ctx,
            CancellationToken::new(),
        );
        let mut final_text = String::new();
        while let Some(u) = stream.next().await {
            if u.kind == UpdateType::Content {
                if let Some(t) = u.content {
                    final_text.push_str(&t);
                }
            }
        }
        assert!(final_text.contains("Adjusted approach after warning"));

        let recorded = seen.lock().unwrap();
        assert_eq!(recorded.len(), 3);
        let second_tool_msg = recorded[2]
            .iter()
            .rev()
            .find(|m| m.role == "tool")
            .and_then(|m| m.content.as_ref().and_then(|c| c.as_str()))
            .expect("second tool result message");
        assert!(
            second_tool_msg.contains("Harness warning: You just repeated the exact same tool call"),
            "expected pre-break warning on strike 2, got: {second_tool_msg}"
        );
    }

    #[test]
    fn recovers_tagged_and_headless_qwen_xml_tool_calls_only_for_registered_tools() {
        use crate::tools::{AgentTool, ToolExecutionContext, ToolResult};
        use async_trait::async_trait;
        use serde_json::{json, Value};

        struct DummyGlob;
        #[async_trait]
        impl AgentTool for DummyGlob {
            fn name(&self) -> &str {
                "glob"
            }
            fn description(&self) -> &str {
                "glob files"
            }
            fn parameters_schema(&self) -> Value {
                json!({"type": "object"})
            }
            async fn execute(
                &self,
                _args: Value,
                _ctx: ToolExecutionContext,
                _cancel: CancellationToken,
            ) -> crate::Result<ToolResult> {
                Ok(ToolResult::success("ok"))
            }
        }

        let reg = ToolRegistry::new();
        reg.register(Arc::new(DummyGlob));

        // Exact headless payload emitted by Qwen3/Prelude-9B when `<tool_call>` opening tag is omitted:
        let raw = "\n{\"name\": \"glob\", \"arguments\": {\"pattern\": \"**\"}}\n</tool_call>";
        let (cleaned, calls) =
            recover_inline_xml_tool_calls(raw, &reg).expect("should recover registered glob call");
        assert_eq!(cleaned, "");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].function.name, "glob");
        assert_eq!(calls[0].function.arguments, "{\"pattern\":\"**\"}");

        // Full `<tool_call>...</tool_call>` with leading prose preserved:
        let raw2 = "Checking files:\n<tool_call>\n{\"name\": \"glob\", \"arguments\": {\"pattern\": \"src/**/*.rs\"}}\n</tool_call>";
        let (cleaned2, calls2) =
            recover_inline_xml_tool_calls(raw2, &reg).expect("should recover tagged glob call");
        assert_eq!(cleaned2, "Checking files:");
        assert_eq!(calls2.len(), 1);
        assert_eq!(calls2[0].function.name, "glob");

        // Unregistered tool name must NOT be fabricated:
        let raw_bad = "{\"name\": \"not_a_tool\", \"arguments\": {}}\n</tool_call>";
        assert!(recover_inline_xml_tool_calls(raw_bad, &reg).is_none());
    }

    #[tokio::test]
    async fn steering_mid_run_delivers_followup_and_continues_instead_of_stopping() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let call_1 = AgentToolCall::new("c1", 0, "missing_tool", "{\"step\":1}");
        let provider = Arc::new(ScriptedProvider {
            turns: Mutex::new(vec![
                Ok(vec![ProviderResponseChunk {
                    tool_calls: Some(vec![call_1]),
                    finish_reason: Some("tool_calls".into()),
                    ..ProviderResponseChunk::default()
                }]),
                Ok(vec![ProviderResponseChunk {
                    content: Some("Pivoted to steered instruction.".into()),
                    finish_reason: Some("stop".into()),
                    ..ProviderResponseChunk::default()
                }]),
            ]),
            seen_messages: seen.clone(),
        });

        let registry = ToolRegistry::new();
        let executor = Arc::new(ToolExecutor::new(registry.clone()));
        let agent_loop = AgentLoop::new(provider, registry, executor);

        let stop_flag = Arc::new(crate::steering::SteeringStop::new());
        // Even if SteeringStop was raised while the user began typing, a queued
        // SteeringQueue message must clear the stop flag and continue the run!
        stop_flag.request();
        let queue = crate::injection::SteeringQueue::new();
        queue.push("Actually inspect auth.rs instead");

        let mut ctx = AgentRunContext {
            model: "test-model".into(),
            steering: Some(stop_flag.clone()),
            ..AgentRunContext::default()
        };
        ctx.state
            .set(crate::injection::STEERING_QUEUE_KEY, queue.clone());

        let resp = agent_loop
            .execute(
                vec![AgentMessage::user("start task")],
                ctx,
                CancellationToken::new(),
            )
            .await;

        assert_eq!(resp.content, "Pivoted to steered instruction.");
        assert!(!stop_flag.is_requested(), "SteeringStop must be cleared when steering is delivered");
        let recorded = seen.lock().unwrap();
        assert_eq!(recorded.len(), 2, "must execute second turn for steered prompt");
        assert!(
            recorded[1].iter().any(|m| m.role == "user" && m.text() == "Actually inspect auth.rs instead"),
            "second LLM call must include the steered user message"
        );
        assert!(
            resp.messages.iter().any(|m| m.role == "user" && m.text() == "Actually inspect auth.rs instead"),
            "RunCollector must retain the steered user message for persistence"
        );
    }
}

/// Recovers `<tool_call>{...}</tool_call>` (or Qwen3/Hermes headless `{...}\n</tool_call>`
/// where the opening `<tool_call>` tag was swallowed after `</think>`) when the upstream
/// SSE parser delivered the block as plain `content` instead of `tool_calls`.
/// Only accepts calls whose `name` is registered in `tools`.
fn recover_inline_xml_tool_calls(
    content: &str,
    tools: &ToolRegistry,
) -> Option<(String, Vec<AgentToolCall>)> {
    const CLOSE: &str = "</tool_call>";
    const OPEN: &str = "<tool_call>";

    let mut remaining = content.to_owned();
    let mut recovered = Vec::new();
    let mut search_from = 0usize;

    while let Some(rel_close) = remaining[search_from..].find(CLOSE) {
        let close_idx = search_from + rel_close;
        let close_end = close_idx + CLOSE.len();
        let before = &remaining[..close_idx];

        let candidate_range = if let Some(open_idx) = before.rfind(OPEN) {
            let json_slice = before[open_idx + OPEN.len()..].trim();
            parse_recovered_tool_json(json_slice, tools).map(|(name, args)| (open_idx, close_end, name, args))
        } else {
            find_trailing_json_object(before)
                .and_then(|(json_start, json_slice)| {
                    parse_recovered_tool_json(json_slice, tools)
                        .map(|(name, args)| (json_start, close_end, name, args))
                })
        };

        if let Some((start_idx, end_idx, name, args)) = candidate_range {
            let idx = recovered.len();
            let id = format!("recovered-tool-{}-{idx}", uuid::Uuid::new_v4().simple());
            recovered.push(AgentToolCall::new(id, idx, name, args));
            remaining.replace_range(start_idx..end_idx, "");
            search_from = start_idx.min(remaining.len());
        } else {
            search_from = close_end;
        }
    }

    if recovered.is_empty() {
        None
    } else {
        Some((remaining.trim().to_owned(), recovered))
    }
}

fn find_trailing_json_object(before_close: &str) -> Option<(usize, &str)> {
    let trimmed = before_close.trim_end();
    if !trimmed.ends_with('}') {
        return None;
    }
    let end = trimmed.len();
    for (idx, ch) in trimmed.char_indices().rev() {
        if ch == '{' {
            let candidate = &trimmed[idx..end];
            if serde_json::from_str::<serde_json::Value>(candidate).is_ok() {
                return Some((idx, candidate));
            }
        }
    }
    None
}

fn parse_recovered_tool_json(raw: &str, tools: &ToolRegistry) -> Option<(String, String)> {
    let val: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    let obj = val.as_object()?;
    let name = obj.get("name")?.as_str()?.trim();
    if name.is_empty() {
        return None;
    }
    let tool = tools.try_get(name)?;
    let args_str = match obj.get("arguments") {
        None | Some(serde_json::Value::Null) => "{}".to_owned(),
        Some(serde_json::Value::Object(map)) => serde_json::to_string(map).ok()?,
        Some(serde_json::Value::String(s)) => {
            let parsed: serde_json::Value = serde_json::from_str(s).ok()?;
            if !parsed.is_object() {
                return None;
            }
            serde_json::to_string(&parsed).ok()?
        }
        _ => return None,
    };
    Some((tool.name().to_owned(), args_str))
}
