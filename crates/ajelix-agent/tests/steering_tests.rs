use ajelix_agent::agent_loop::AgentLoop;
use ajelix_agent::context::AgentRunContext;
use ajelix_agent::message::{AgentMessage, AgentToolCall};
use ajelix_agent::provider::{AIProvider, ProviderResponseChunk, ProviderStream};
use ajelix_agent::response::{AgentResponse, UpdateType};
use ajelix_agent::steering::SteeringStop;
use ajelix_agent::tools::{
    AgentTool, ToolExecutionContext, ToolExecutor, ToolRegistry, ToolResult,
};
use ajelix_agent::CancellationToken;
use futures::StreamExt;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

#[test]
fn stop_signal_supports_request_and_clear() {
    let stop = SteeringStop::new();
    assert!(!stop.is_requested());

    stop.request();
    assert!(stop.is_requested());

    stop.clear();
    assert!(!stop.is_requested());
    assert!(!SteeringStop::default().is_requested());
}

struct RecordingProvider {
    requests: Arc<Mutex<Vec<Vec<AgentMessage>>>>,
    stop: Option<Arc<SteeringStop>>,
}

#[async_trait::async_trait]
impl AIProvider for RecordingProvider {
    fn provider_name(&self) -> &str {
        "recording-steering-stop"
    }

    async fn send_message(
        &self,
        _messages: Vec<AgentMessage>,
        _context: AgentRunContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<AgentResponse> {
        Ok(AgentResponse::success("test", "finished", None))
    }

    async fn send_message_streaming(
        &self,
        messages: Vec<AgentMessage>,
        _context: AgentRunContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ProviderStream> {
        let request_index = {
            let mut requests = self.requests.lock().unwrap();
            requests.push(messages);
            requests.len() - 1
        };
        let stop = self.stop.clone();

        if request_index == 0 {
            Ok(Box::pin(async_stream::stream! {
                if let Some(stop) = stop {
                    stop.request();
                }
                yield Ok(ProviderResponseChunk {
                    tool_calls: Some(vec![AgentToolCall::new(
                        "call-0", 0, "finish_step", "{}",
                    )]),
                    is_complete: true,
                    finish_reason: Some("tool_calls".into()),
                    ..ProviderResponseChunk::default()
                });
            }))
        } else {
            Ok(Box::pin(futures::stream::iter([
                Ok(ProviderResponseChunk {
                    content: Some("finished".into()),
                    ..ProviderResponseChunk::default()
                }),
                Ok(ProviderResponseChunk {
                    is_complete: true,
                    finish_reason: Some("stop".into()),
                    ..ProviderResponseChunk::default()
                }),
            ])))
        }
    }

    fn get_tools(&self) -> Vec<ajelix_agent::tools::ProviderTool> {
        Vec::new()
    }
}

struct SuccessTool;

#[async_trait::async_trait]
impl AgentTool for SuccessTool {
    fn name(&self) -> &str {
        "finish_step"
    }

    fn description(&self) -> &str {
        "Completes one tool step"
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object"})
    }

    async fn execute(
        &self,
        _arguments: Value,
        _context: ToolExecutionContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ToolResult> {
        Ok(ToolResult::success("step complete"))
    }
}

fn agent_loop(provider: Arc<RecordingProvider>) -> AgentLoop {
    let tools = ToolRegistry::new();
    tools.register(Arc::new(SuccessTool));
    AgentLoop::new(provider, tools.clone(), Arc::new(ToolExecutor::new(tools)))
}

#[tokio::test]
async fn stop_during_first_response_finishes_tool_batch_without_another_model_call() {
    const QUEUED_CLIENT_TEXT: &str = "change direction after this run";

    let stop = Arc::new(SteeringStop::new());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let provider = Arc::new(RecordingProvider {
        requests: requests.clone(),
        stop: Some(stop.clone()),
    });
    let initial = AgentMessage::user("start");
    let context = AgentRunContext {
        steering: Some(stop),
        ..AgentRunContext::default()
    };

    let updates = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        agent_loop(provider)
            .execute_streaming(vec![initial.clone()], context, CancellationToken::new())
            .collect::<Vec<_>>(),
    )
    .await
    .expect("gracefully stopped loop must complete");

    let requests = requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        1,
        "stop must prevent the next provider call"
    );
    assert_eq!(requests[0], vec![initial.clone()]);
    assert!(
        requests
            .iter()
            .flatten()
            .all(|message| { message.content_as_string() != Some(QUEUED_CLIENT_TEXT) }),
        "client-queued steering text must not enter active model history"
    );

    assert_eq!(
        updates
            .iter()
            .filter(|update| update.kind == UpdateType::ToolCallComplete)
            .count(),
        1,
        "the current tool batch must finish",
    );
    assert!(updates
        .iter()
        .any(|update| update.kind == UpdateType::TurnComplete));
    let starts = updates
        .iter()
        .filter(|update| update.kind == UpdateType::MessageStart)
        .collect::<Vec<_>>();
    assert_eq!(starts.len(), 1, "no next-iteration MessageStart is emitted");
    let metadata = starts[0].metadata.as_ref().unwrap();
    assert!(!metadata.contains_key("steered"));
    assert!(!metadata.contains_key("parentMessageId"));
    let loop_complete = updates.last().unwrap();
    assert_eq!(loop_complete.kind, UpdateType::LoopComplete);
    assert_eq!(
        loop_complete.metadata.as_ref().unwrap()["status"],
        json!("Completed")
    );
}

#[tokio::test]
async fn run_without_stop_request_continues_normally() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let provider = Arc::new(RecordingProvider {
        requests: requests.clone(),
        stop: None,
    });
    let initial = AgentMessage::user("start");

    let updates = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        agent_loop(provider)
            .execute_streaming(
                vec![initial.clone()],
                AgentRunContext::default(),
                CancellationToken::new(),
            )
            .collect::<Vec<_>>(),
    )
    .await
    .expect("ordinary loop must complete");

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0], vec![initial]);
    assert_eq!(
        requests[1]
            .iter()
            .map(|message| message.role.as_str())
            .collect::<Vec<_>>(),
        vec!["user", "assistant", "tool"]
    );
    assert_eq!(requests[1][2].content_as_string(), Some("step complete"));
    assert!(updates.iter().any(|update| {
        update.kind == UpdateType::Content && update.content.as_deref() == Some("finished")
    }));
    assert_eq!(
        updates
            .iter()
            .filter(|update| update.kind == UpdateType::MessageStart)
            .count(),
        2
    );
    assert_eq!(updates.last().unwrap().kind, UpdateType::LoopComplete);
}
