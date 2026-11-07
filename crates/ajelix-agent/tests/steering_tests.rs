use ajelix_agent::agent_loop::AgentLoop;
use ajelix_agent::context::AgentRunContext;
use ajelix_agent::message::{AgentMessage, AgentToolCall};
use ajelix_agent::provider::{AIProvider, ProviderResponseChunk, ProviderStream};
use ajelix_agent::response::{AgentResponse, UpdateType};
use ajelix_agent::steering::SteeringInbox;
use ajelix_agent::tools::{
    AgentTool, ToolExecutionContext, ToolExecutor, ToolRegistry, ToolResult,
};
use ajelix_agent::CancellationToken;
use futures::StreamExt;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn inbox_starts_empty() {
    assert!(SteeringInbox::new().claim().await.is_empty());
    assert!(SteeringInbox::default().claim().await.is_empty());
}

#[tokio::test]
async fn inbox_claims_in_fifo_order_and_drains() {
    let inbox = SteeringInbox::new();
    let first = AgentMessage::user("first");
    let second = AgentMessage::user("second");
    inbox.push(first.clone()).await;
    inbox.push(second.clone()).await;

    assert_eq!(inbox.claim().await, vec![first, second]);
    assert!(inbox.claim().await.is_empty());
}

#[tokio::test]
async fn inbox_clear_discards_only_pending_messages() {
    let inbox = SteeringInbox::new();
    inbox.push(AgentMessage::user("discard")).await;
    inbox.clear().await;
    assert!(inbox.claim().await.is_empty());

    let retained = AgentMessage::user("after clear");
    inbox.push(retained.clone()).await;
    assert_eq!(inbox.claim().await, vec![retained]);
}

#[tokio::test]
async fn inboxes_are_isolated_per_instance() {
    let first = SteeringInbox::new();
    let second = SteeringInbox::new();
    let message = AgentMessage::user("first run only");
    first.push(message.clone()).await;

    assert!(second.claim().await.is_empty());
    assert_eq!(first.claim().await, vec![message]);
}

#[tokio::test]
async fn concurrent_producers_deliver_every_message_exactly_once() {
    const PRODUCERS: usize = 8;
    const MESSAGES_PER_PRODUCER: usize = 25;

    let inbox = Arc::new(SteeringInbox::new());
    let mut producers = Vec::new();
    for producer in 0..PRODUCERS {
        let inbox = inbox.clone();
        producers.push(tokio::spawn(async move {
            for sequence in 0..MESSAGES_PER_PRODUCER {
                inbox
                    .push(AgentMessage::user(format!("{producer}:{sequence}")))
                    .await;
            }
        }));
    }
    for producer in producers {
        producer.await.unwrap();
    }

    let expected = (0..PRODUCERS)
        .flat_map(|producer| {
            (0..MESSAGES_PER_PRODUCER).map(move |sequence| format!("{producer}:{sequence}"))
        })
        .collect::<HashSet<_>>();
    let claimed = inbox.claim().await;
    let actual = claimed
        .iter()
        .map(|message| message.content_as_string().unwrap().to_owned())
        .collect::<HashSet<_>>();
    assert_eq!(claimed.len(), PRODUCERS * MESSAGES_PER_PRODUCER);
    assert_eq!(actual, expected);
    assert!(inbox.claim().await.is_empty());
}

struct RecordingSteeringProvider {
    requests: Arc<Mutex<Vec<Vec<AgentMessage>>>>,
    inbox: Arc<SteeringInbox>,
    steered: AgentMessage,
}

#[async_trait::async_trait]
impl AIProvider for RecordingSteeringProvider {
    fn provider_name(&self) -> &str {
        "recording-steering"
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

        if request_index < 2 {
            let inbox = self.inbox.clone();
            let steered = self.steered.clone();
            let call_id = format!("call-{request_index}");
            Ok(Box::pin(async_stream::stream! {
                if request_index == 0 {
                    inbox.push(steered).await;
                }
                yield Ok(ProviderResponseChunk {
                    tool_calls: Some(vec![AgentToolCall::new(
                        call_id, 0, "finish_step", "{}",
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

#[tokio::test]
async fn steer_pushed_during_first_response_reaches_next_model_history_once() {
    let inbox = Arc::new(SteeringInbox::new());
    let steered = AgentMessage::user("change direction");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let provider = Arc::new(RecordingSteeringProvider {
        requests: requests.clone(),
        inbox: inbox.clone(),
        steered: steered.clone(),
    });
    let tools = ToolRegistry::new();
    tools.register(Arc::new(SuccessTool));
    let agent_loop = AgentLoop::new(provider, tools.clone(), Arc::new(ToolExecutor::new(tools)));
    let initial = AgentMessage::user("start");
    let context = AgentRunContext {
        steering: Some(inbox.clone()),
        ..AgentRunContext::default()
    };

    let updates = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        agent_loop
            .execute_streaming(vec![initial.clone()], context, CancellationToken::new())
            .collect::<Vec<_>>(),
    )
    .await
    .expect("steered loop must complete");

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0], vec![initial.clone()]);
    assert_eq!(requests[1].len(), 4);
    assert_eq!(
        requests[1]
            .iter()
            .map(|message| message.role.as_str())
            .collect::<Vec<_>>(),
        vec!["user", "assistant", "tool", "user"]
    );
    assert_eq!(requests[1][0], initial);
    assert_eq!(requests[1][3], steered);
    assert_eq!(requests[2].len(), 6);
    assert_eq!(
        requests[2]
            .iter()
            .filter(|message| message.content_as_string() == Some("change direction"))
            .count(),
        1,
        "the steered message must remain in the final model history"
    );
    drop(requests);
    assert!(inbox.claim().await.is_empty());

    let starts = updates
        .iter()
        .filter(|update| update.kind == UpdateType::MessageStart)
        .collect::<Vec<_>>();
    assert_eq!(starts.len(), 4);
    assert_eq!(
        starts
            .iter()
            .map(|update| {
                update
                    .metadata
                    .as_ref()
                    .and_then(|metadata| metadata.get("steered"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            })
            .collect::<Vec<_>>(),
        vec![false, true, false, false]
    );
    assert_eq!(
        starts
            .iter()
            .map(|update| update.metadata.as_ref().unwrap()["iteration"].clone())
            .collect::<Vec<_>>(),
        vec![json!(0), json!(1), json!(1), json!(2)]
    );
    assert_eq!(updates.last().unwrap().kind, UpdateType::LoopComplete);
}
