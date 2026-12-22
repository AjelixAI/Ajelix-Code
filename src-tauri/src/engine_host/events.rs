use super::*;

/// Live stream item emitted by `EngineHost::send_message_with_channel` for
/// headless / CLI / TUI consumers (identical events to Desktop's Tauri IPC).
#[derive(Debug, Clone)]
pub enum EngineStreamEvent {
    Event(RunEvent),
    Done(RunDone),
}

#[derive(Clone)]
pub(super) struct RunEventSink {
    /// None when created for a channel-based consumer (CLI / TUI) or headless build.
    #[cfg(feature = "desktop")]
    pub(super) app: Option<AppHandle>,
    channel: Option<tokio::sync::mpsc::UnboundedSender<EngineStreamEvent>>,
    storage: Arc<Storage>,
    run_id: String,
    chat_id: String,
    state: Arc<Mutex<RunEventSinkState>>,
}

#[derive(Default)]
struct RunEventSinkState {
    next_sequence: u64,
    terminal: Option<RunState>,
}

impl RunEventSink {
    #[cfg(feature = "desktop")]
    pub(super) fn new(app: AppHandle, storage: Arc<Storage>, run_id: String, chat_id: String) -> Self {
        Self {
            app: Some(app),
            channel: None,
            storage,
            run_id,
            chat_id,
            state: Arc::new(Mutex::new(RunEventSinkState {
                next_sequence: 1,
                terminal: None,
            })),
        }
    }

    pub(super) fn new_channel(
        channel: tokio::sync::mpsc::UnboundedSender<EngineStreamEvent>,
        storage: Arc<Storage>,
        run_id: String,
        chat_id: String,
    ) -> Self {
        Self {
            #[cfg(feature = "desktop")]
            app: None,
            channel: Some(channel),
            storage,
            run_id,
            chat_id,
            state: Arc::new(Mutex::new(RunEventSinkState {
                next_sequence: 1,
                terminal: None,
            })),
        }
    }

    pub(super) async fn event(&self, event: String, data: Value) -> Result<()> {
        let data = serde_json::to_string(&data).unwrap_or_else(|_| "{}".into());
        self.event_data(event, data).await
    }

    pub(super) async fn event_data(&self, event: String, data: String) -> Result<()> {
        let mut state = self.state.lock().await;
        if state.terminal.is_some() {
            return Ok(());
        }
        let event = RunEvent {
            run_id: self.run_id.clone(),
            chat_id: self.chat_id.clone(),
            event,
            data,
            sequence: format!("{}-0", state.next_sequence),
            state: None,
        };
        // A live success is never emitted unless its exact replay record exists.
        self.storage.append_run_event(&event)?;
        state.next_sequence += 1;
        if let Some(tx) = &self.channel {
            let _ = tx.send(EngineStreamEvent::Event(event.clone()));
        }
        #[cfg(feature = "desktop")]
        if let Some(app) = &self.app {
            let _ = app.emit("run-event", event);
        }
        Ok(())
    }

    pub(super) async fn finish(&self, terminal: RunState) {
        debug_assert!(terminal.is_terminal());
        let mut state = self.state.lock().await;
        if state.terminal.is_some() {
            return;
        }
        let candidate = RunEvent {
            run_id: self.run_id.clone(),
            chat_id: self.chat_id.clone(),
            event: "done".into(),
            data: "{}".into(),
            sequence: format!("{}-0", state.next_sequence),
            state: Some(terminal),
        };
        let persisted = self.storage.append_terminal_event(&candidate);
        let emitted = match persisted {
            Ok(Some(event)) => Some(event),
            Ok(None) => None,
            // Replaying an unavailable write is still preferable to pretending
            // the provider run succeeded or leaving the UI active forever.
            Err(_) => Some(candidate),
        };
        state.next_sequence += 1;
        if let Some(event) = emitted {
            state.terminal = event.state;
            if let Some(done) = RunDone::from_event(&event) {
                if let Some(tx) = &self.channel {
                    let _ = tx.send(EngineStreamEvent::Done(done.clone()));
                }
                #[cfg(feature = "desktop")]
                if let Some(app) = &self.app {
                    let _ = app.emit("run-done", done);
                }
            }
        } else {
            state.terminal = Some(terminal);
        }
    }
}


pub(super) async fn fail_run(sink: &RunEventSink, message: String) {
    let _ = sink
        .event("error".into(), json!({"message": message}))
        .await;
    sink.finish(RunState::Failed).await;
}

pub(super) async fn forward_updates(
    sink: &RunEventSink,
    mut updates: ajelix_agent::response::UpdateStream,
    agent_name: &str,
) -> Result<RunState> {
    use crate::stream_batcher::{DeltaChannel, StreamFrameBatcher};
    use futures_util::StreamExt;
    use std::time::Instant;

    let mut batcher = StreamFrameBatcher::new();
    let mut outcome = RunState::Completed;
    loop {
        let incoming = if let Some(wait) = batcher.time_until_flush(Instant::now()) {
            if wait.is_zero() {
                if let Some(frame) = batcher.flush() {
                    sink.event_data(frame.channel.as_str().to_owned(), frame.json_payload)
                        .await?;
                }
                continue;
            }
            match tokio::time::timeout(wait, updates.next()).await {
                Ok(update) => update,
                Err(_) => {
                    if let Some(frame) = batcher.flush() {
                        sink.event_data(frame.channel.as_str().to_owned(), frame.json_payload)
                            .await?;
                    }
                    continue;
                }
            }
        } else {
            updates.next().await
        };
        let Some(update) = incoming else { break };
        match update.kind {
            UpdateType::Content | UpdateType::Reasoning => {
                let (channel, text) = if update.kind == UpdateType::Content {
                    (DeltaChannel::Content, update.content.as_deref().unwrap_or(""))
                } else {
                    (
                        DeltaChannel::Reasoning,
                        update.reasoning.as_deref().unwrap_or(""),
                    )
                };
                if let Some(frame) = batcher.push(channel, text, Instant::now()) {
                    sink.event_data(frame.channel.as_str().to_owned(), frame.json_payload)
                        .await?;
                }
            }
            _ => {
                if let Some(frame) = batcher.flush() {
                    sink.event_data(frame.channel.as_str().to_owned(), frame.json_payload)
                        .await?;
                }
                if let Some(terminal) = terminal_state_for_update(update.kind) {
                    outcome = terminal;
                }
                let (event, data) = map_update(update, agent_name);
                sink.event(event, data).await?;
            }
        }
    }
    if let Some(frame) = batcher.flush() {
        sink.event_data(frame.channel.as_str().to_owned(), frame.json_payload)
            .await?;
    }
    Ok(outcome)
}

pub(super) struct LiveUpdateForwarder {
    sink: RunEventSink,
    batcher: crate::stream_batcher::StreamFrameBatcher,
    agent_name: String,
    outcome: RunState,
}

impl LiveUpdateForwarder {
    pub(super) fn new(sink: RunEventSink, agent_name: String) -> Self {
        Self {
            sink,
            batcher: crate::stream_batcher::StreamFrameBatcher::new(),
            agent_name,
            outcome: RunState::Completed,
        }
    }

    pub(super) async fn push(&mut self, update: AgentResponseUpdate) {
        use crate::stream_batcher::DeltaChannel;
        use std::time::Instant;

        match update.kind {
            UpdateType::Content | UpdateType::Reasoning => {
                let (channel, text) = if update.kind == UpdateType::Content {
                    (DeltaChannel::Content, update.content.as_deref().unwrap_or(""))
                } else {
                    (
                        DeltaChannel::Reasoning,
                        update.reasoning.as_deref().unwrap_or(""),
                    )
                };
                if let Some(frame) = self.batcher.push(channel, text, Instant::now()) {
                    let _ = self
                        .sink
                        .event_data(frame.channel.as_str().to_owned(), frame.json_payload)
                        .await;
                }
            }
            _ => {
                if let Some(frame) = self.batcher.flush() {
                    let _ = self
                        .sink
                        .event_data(frame.channel.as_str().to_owned(), frame.json_payload)
                        .await;
                }
                if let Some(terminal) = terminal_state_for_update(update.kind) {
                    self.outcome = terminal;
                }
                let (event, data) = map_update(update, &self.agent_name);
                let _ = self.sink.event(event, data).await;
            }
        }
    }

    pub(super) async fn flush_and_finish(&mut self, override_terminal: Option<RunState>) {
        if let Some(frame) = self.batcher.flush() {
            let _ = self
                .sink
                .event_data(frame.channel.as_str().to_owned(), frame.json_payload)
                .await;
        }
        self.sink.finish(override_terminal.unwrap_or(self.outcome)).await;
    }
}

pub(super) fn terminal_state_for_update(kind: UpdateType) -> Option<RunState> {
    match kind {
        UpdateType::Error | UpdateType::BudgetExceeded => Some(RunState::Failed),
        UpdateType::Cancellation => Some(RunState::Cancelled),
        _ => None,
    }
}

fn metadata_to_json(metadata: &ajelix_agent::response::Metadata) -> Value {
    serde_json::to_value(metadata).unwrap_or_else(|_| json!({}))
}

fn map_update(update: AgentResponseUpdate, agent_name: &str) -> (String, Value) {
    let metadata = update.metadata.clone().unwrap_or_default();
    match update.kind {
        UpdateType::MessageStart => {
            let mut data = metadata;
            data.insert("agentName".into(), json!(agent_name));
            ("message_start".into(), metadata_to_json(&data))
        }
        UpdateType::ToolCallDelta => {
            let delta = update.tool_call_delta.unwrap_or_else(|| {
                ajelix_agent::response::ToolCallDeltaUpdate {
                    index: 0,
                    tool_name: None,
                    arguments_delta: String::new(),
                    arguments_so_far: String::new(),
                }
            });
            (
                "tool_call_delta".into(),
                json!({"tool": delta.tool_name, "index": delta.index, "argumentsDelta": delta.arguments_delta, "argumentsSoFar": delta.arguments_so_far}),
            )
        }
        UpdateType::ToolCallStart => {
            let call = update.tool_call.unwrap_or_default();
            (
                "tool_start".into(),
                json!({"toolCallId": call.tool_call_id, "tool": call.tool_name}),
            )
        }
        UpdateType::ToolCallsStart => ("tool_calls_start".into(), metadata_to_json(&metadata)),
        UpdateType::ToolCallExecuting => {
            let call = update.tool_call.unwrap_or_default();
            (
                "tool_executing".into(),
                json!({"toolCallId": call.tool_call_id, "tool": call.tool_name, "arguments": call.arguments}),
            )
        }
        UpdateType::ToolCallComplete => {
            let call = update.tool_call.unwrap_or_default();
            (
                "tool_complete".into(),
                json!({
                    "toolCallId": call.tool_call_id,
                    "tool": call.tool_name,
                    "result": call.result,
                    "isError": call.is_error,
                    // Structured result facts (added/removed/created for a file
                    // write). Absent for tools that carry none.
                    "metadata": call.metadata,
                }),
            )
        }
        UpdateType::ToolCallsEnd => ("tool_calls_end".into(), metadata_to_json(&metadata)),
        UpdateType::TurnComplete => ("turn_complete".into(), metadata_to_json(&metadata)),
        UpdateType::MessageComplete => {
            ("message_complete".into(), json!({"agentName": agent_name}))
        }
        UpdateType::LoopComplete => ("loop_complete".into(), metadata_to_json(&metadata)),
        UpdateType::Checkpoint => (
            "checkpoint".into(),
            json!({"content": update.content, "metadata": metadata}),
        ),
        UpdateType::Error => {
            let error = update.error.unwrap_or(ajelix_agent::response::ErrorUpdate {
                message: "Agent error".into(),
                code: None,
                is_recoverable: false,
                recovery_suggestion: None,
            });
            (
                "error".into(),
                json!({"message": error.message, "code": error.code, "recoverable": error.is_recoverable}),
            )
        }
        UpdateType::Cancellation => ("cancelled".into(), json!({"message": update.content})),
        UpdateType::AgentHandoff => (
            "agent_handoff".into(),
            json!({"agentId": update.agent_id, "content": update.content, "metadata": metadata}),
        ),
        UpdateType::BudgetExceeded => (
            "error".into(),
            json!({"message": update.content.unwrap_or_else(|| "Budget exceeded".into()), "code": "BUDGET_EXCEEDED"}),
        ),
        UpdateType::RetryingAfterError => ("retrying".into(), metadata_to_json(&metadata)),
        UpdateType::StreamReset => ("stream_reset".into(), json!({"reason": update.content})),
        UpdateType::Content | UpdateType::Reasoning => {
            unreachable!("stream deltas are coalesced separately")
        }
    }
}

