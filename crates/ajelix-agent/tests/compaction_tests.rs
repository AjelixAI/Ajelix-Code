use ajelix_agent::context::AgentRunContext;
use ajelix_agent::memory::{
    compaction_trigger_tokens, input_budget_tokens, InMemoryMessageStore, MessageStore,
    SummarizingContextCompactor,
};
use ajelix_agent::message::{AgentMessage, AgentToolCall};
use ajelix_agent::tokenizer::Tokenizer;
use ajelix_agent::CancellationToken;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

fn context(chat_id: Uuid) -> AgentRunContext {
    AgentRunContext {
        user_id: "user".into(),
        chat_id,
        project_id: Uuid::new_v4(),
        model: "test-model".into(),
        max_context_tokens: 100_000,
        ..AgentRunContext::default()
    }
}

fn token() -> CancellationToken {
    CancellationToken::new()
}

fn estimate_tokens(message: &AgentMessage) -> usize {
    (serde_json::to_string(message).unwrap().len() + 3) / 4
}

fn estimate_total(messages: &[AgentMessage]) -> usize {
    messages.iter().map(estimate_tokens).sum()
}

#[tokio::test]
async fn arc_checkpoint_is_deterministic_parented_and_addressable() {
    let chat_id = Uuid::new_v4();
    let context = context(chat_id);
    let store = Arc::new(InMemoryMessageStore::new(Tokenizer::new("unavailable")));
    let compactor =
        SummarizingContextCompactor::with_tokenizer(store.clone(), Tokenizer::new("unavailable"));

    let mut write = AgentMessage::assistant("");
    write.tool_calls = Some(vec![AgentToolCall::new(
        "write-1",
        0,
        "write_file",
        json!({"path": "src/main.rs"}).to_string(),
    )]);
    let mut read = AgentMessage::assistant("");
    read.tool_calls = Some(vec![AgentToolCall::new(
        "read-1",
        0,
        "read_file",
        json!({"path": "src/main.rs"}).to_string(),
    )]);
    let archived = AgentMessage::tool("write-1", "write_file", "exact original observation");
    let archived_id = archived.id;
    let messages = vec![
        AgentMessage::system("You are precise."),
        AgentMessage::user("Build the extension."),
        write,
        archived,
        read,
        AgentMessage::tool("read-1", "read_file", "fn main() {}"),
        AgentMessage::assistant("Implementation is in place."),
        AgentMessage::assistant("I will verify it next."),
        AgentMessage::assistant("The implementation and checks are separate steps."),
        AgentMessage::user("Continue with tests."),
    ];
    store
        .save_messages("user", chat_id, messages.clone(), token())
        .await
        .unwrap();

    let result = compactor
        .force_compact(&messages, &context, token())
        .await
        .unwrap();
    assert!(result.was_compacted);
    let summary = result.summary.unwrap();
    assert_eq!(summary.session_intent, "Build the extension.");
    assert_eq!(summary.current_state, "fn main() {}");
    assert_eq!(summary.files_modified, vec!["src/main.rs"]);
    assert_eq!(summary.files_examined, vec!["src/main.rs"]);

    let checkpoint = result
        .compacted_messages
        .iter()
        .find(|message| message.is_checkpoint == Some(true))
        .unwrap();
    assert_eq!(checkpoint.role, "assistant");
    assert_eq!(
        checkpoint.parent_message_id,
        Some(messages.last().unwrap().id)
    );
    let checkpoint_text = checkpoint.content_as_display_text().unwrap();
    assert!(checkpoint_text.contains("===ARCHIVED_OBSERVATIONS==="));
    assert!(checkpoint_text.contains(&archived_id.to_string()));
    assert!(checkpoint_text.contains("tool=write_file"));

    let repeat = compactor
        .generate_summary(&messages[1..4], &context, token())
        .await
        .unwrap();
    assert_eq!(repeat.session_intent, summary.session_intent);
    assert_eq!(repeat.files_modified, summary.files_modified);
    assert_eq!(repeat.current_state, "exact original observation");

    let full_history = store
        .get_history("user", chat_id, None, token())
        .await
        .unwrap();
    assert_eq!(
        full_history
            .iter()
            .find(|message| message.id == archived_id)
            .unwrap()
            .content_as_display_text()
            .as_deref(),
        Some("exact original observation")
    );
    assert!(store
        .get_history_for_model("user", chat_id, token())
        .await
        .unwrap()
        .iter()
        .any(|message| message.id == checkpoint.id));
}

#[tokio::test]
async fn arc_pruning_cites_original_and_preserves_parentage() {
    let chat_id = Uuid::new_v4();
    let context = context(chat_id);
    let store = Arc::new(InMemoryMessageStore::new(Tokenizer::new("unavailable")));
    let compactor =
        SummarizingContextCompactor::with_tokenizer(store.clone(), Tokenizer::new("unavailable"));
    let parent = Uuid::new_v4();
    let mut original = (0..8)
        .map(|index| {
            let mut message = AgentMessage::tool(
                format!("call-{index}"),
                "read_file",
                format!("{:040000}", index),
            );
            message.parent_message_id = Some(parent);
            message
        })
        .collect::<Vec<_>>();
    let first_id = original[0].id;
    store
        .save_messages("user", chat_id, original.clone(), token())
        .await
        .unwrap();

    let result = compactor
        .compact_if_needed(&mut original, 80_000, 1_000_000, &context, token())
        .await
        .unwrap();
    assert!(result.was_compacted);
    let marker = original[0].content_as_display_text().unwrap();
    assert!(marker.starts_with("[Archived tool output"));
    assert!(marker.contains(&first_id.to_string()));
    assert!(marker.contains("recall tool"));
    assert_eq!(original[0].parent_message_id, Some(parent));
    assert_eq!(
        store
            .get_history("user", chat_id, None, token())
            .await
            .unwrap()[0]
            .content_as_display_text()
            .as_deref(),
        Some(format!("{:040000}", 0).as_str())
    );
}

#[tokio::test]
async fn repeated_arc_compactions_bound_context_without_mutating_prefixes() {
    const MODEL_CONTEXT: usize = 100_000;
    const TRIGGER_AT: usize = 90_000;
    const RESUMED_BUDGET: usize = 10_000;

    let chat_id = Uuid::new_v4();
    let mut context = context(chat_id);
    context.max_context_tokens = MODEL_CONTEXT;
    let store = Arc::new(InMemoryMessageStore::new(Tokenizer::new("unavailable")));
    let compactor =
        SummarizingContextCompactor::with_tokenizer(store.clone(), Tokenizer::new("unavailable"));
    let initial = vec![
        AgentMessage::system("You are a precise agent."),
        AgentMessage::user("Build the extension."),
    ];
    store
        .save_messages("user", chat_id, initial, token())
        .await
        .unwrap();
    let first_archived = AgentMessage::tool("call-original", "read_file", "x".repeat(20_000));
    let first_archived_id = first_archived.id;
    store
        .save_messages("user", chat_id, vec![first_archived], token())
        .await
        .unwrap();

    let mut previous_history = store
        .get_history_for_model("user", chat_id, token())
        .await
        .unwrap();
    let mut current_tokens = estimate_total(&previous_history);
    let mut compaction_count = 0;
    let mut simulated_new_tokens = 0;

    for cycle in 0..3 {
        while current_tokens < TRIGGER_AT {
            let user = AgentMessage::user(format!("step {simulated_new_tokens}"));
            let tool = AgentMessage::tool(
                format!("call-{simulated_new_tokens}"),
                "bash",
                "a".repeat(8_000),
            );
            let added = estimate_tokens(&user) + estimate_tokens(&tool);
            store
                .save_messages("user", chat_id, vec![user, tool], token())
                .await
                .unwrap();
            simulated_new_tokens += added;

            let history = store
                .get_history_for_model("user", chat_id, token())
                .await
                .unwrap();
            assert!(history.len() >= previous_history.len());
            for (index, previous) in previous_history.iter().enumerate() {
                assert_eq!(history[index].id, previous.id, "row moved at cycle {cycle}");
                assert_eq!(
                    history[index].content_as_display_text(),
                    previous.content_as_display_text(),
                    "prefix mutated outside compaction at cycle {cycle}"
                );
            }
            previous_history = history;
            current_tokens += added;
        }

        let result = compactor
            .force_compact(&previous_history, &context, token())
            .await
            .unwrap();
        assert!(result.was_compacted, "cycle {cycle} did not compact");
        compaction_count += 1;
        assert!(estimate_total(&result.compacted_messages) < RESUMED_BUDGET);
        previous_history = store
            .get_history_for_model("user", chat_id, token())
            .await
            .unwrap();
        current_tokens = estimate_total(&previous_history);
    }

    assert_eq!(compaction_count, 3);
    assert!(simulated_new_tokens > 200_000);
    let full_history = store
        .get_history("user", chat_id, None, token())
        .await
        .unwrap();
    assert_eq!(
        full_history
            .iter()
            .find(|message| message.id == first_archived_id)
            .unwrap()
            .content_as_display_text()
            .as_deref(),
        Some("x".repeat(20_000).as_str())
    );
    let checkpoints = full_history
        .iter()
        .filter(|message| message.is_checkpoint == Some(true))
        .collect::<Vec<_>>();
    assert_eq!(checkpoints.len(), 3);
    assert!(checkpoints
        .iter()
        .all(|message| message.parent_message_id.is_some()));
    assert!(checkpoints.iter().any(|message| message
        .content_as_display_text()
        .is_some_and(|text| text.contains(&first_archived_id.to_string()))));
}

#[test]
fn arc_trigger_and_hard_trim_share_the_same_input_budget() {
    let mut context = context(Uuid::new_v4());
    context.max_output_tokens = Some(10_000);
    let budget = input_budget_tokens(&context, 5_000);
    assert_eq!(budget, 80_904);
    assert_eq!(compaction_trigger_tokens(budget), 72_813);

    context.max_context_tokens = 8_000;
    context.max_output_tokens = Some(32_768);
    assert_eq!(input_budget_tokens(&context, 0), 4_000);
}

#[derive(Clone)]
struct CapturingProvider {
    calls: Arc<tokio::sync::Mutex<Vec<Vec<AgentMessage>>>>,
}

#[async_trait::async_trait]
impl ajelix_agent::provider::AIProvider for CapturingProvider {
    fn provider_name(&self) -> &str {
        "capture"
    }

    async fn send_message(
        &self,
        messages: Vec<AgentMessage>,
        _context: AgentRunContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ajelix_agent::response::AgentResponse> {
        self.calls.lock().await.push(messages);
        Ok(ajelix_agent::response::AgentResponse::success(
            "capture", "done", None,
        ))
    }

    async fn send_message_streaming(
        &self,
        messages: Vec<AgentMessage>,
        _context: AgentRunContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ajelix_agent::provider::ProviderStream> {
        self.calls.lock().await.push(messages);
        Ok(Box::pin(futures::stream::iter([Ok(
            ajelix_agent::provider::ProviderResponseChunk {
                content: Some("done".into()),
                is_complete: true,
                finish_reason: Some("stop".into()),
                ..ajelix_agent::provider::ProviderResponseChunk::default()
            },
        )])))
    }

    fn get_tools(&self) -> Vec<ajelix_agent::tools::ProviderTool> {
        Vec::new()
    }
}

#[tokio::test]
async fn over_budget_agent_run_uses_arc_without_an_auxiliary_model_call() {
    use ajelix_agent::agent::{Agent, AgentConfig, AgentRunner};
    use ajelix_agent::agent_loop::AgentLoop;
    use ajelix_agent::tools::{ToolExecutor, ToolRegistry};
    use futures::StreamExt;

    let chat_id = Uuid::new_v4();
    let store = Arc::new(InMemoryMessageStore::new(Tokenizer::new("unavailable")));
    let provider = CapturingProvider {
        calls: Arc::new(tokio::sync::Mutex::new(Vec::new())),
    };
    let tools = ToolRegistry::new();
    let agent = Agent::new(
        AgentConfig::new("test", "test"),
        AgentLoop::new(
            Arc::new(provider.clone()),
            tools.clone(),
            Arc::new(ToolExecutor::new(tools.clone())),
        ),
        store.clone(),
        Vec::new(),
        tools,
        Some(Arc::new(SummarizingContextCompactor::with_tokenizer(
            store.clone(),
            Tokenizer::new("unavailable"),
        ))),
        None,
        ajelix_agent::middleware::AgentMiddlewarePipeline::default(),
    );

    let payload = |index: usize| format!("observation {index} ").repeat(1_000);
    let first_tool = AgentMessage::tool("call-0", "read_file", payload(0));
    let first_tool_id = first_tool.id;
    let mut history = vec![AgentMessage::user("start"), first_tool];
    history.extend(
        (1..6)
            .map(|index| AgentMessage::tool(format!("call-{index}"), "read_file", payload(index))),
    );
    history.push(AgentMessage::assistant("old work"));
    store
        .save_messages("user", chat_id, history, token())
        .await
        .unwrap();

    let mut run_context = context(chat_id);
    run_context.max_context_tokens = 16_000;
    run_context.max_output_tokens = Some(1_000);
    run_context.current_agent_id = Some(agent.id().into());
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        agent
            .run_streaming_from_store(AgentMessage::user("continue"), run_context, token())
            .collect::<Vec<_>>(),
    )
    .await
    .expect("ARC run must terminate");

    let calls = provider.calls.lock().await;
    assert_eq!(calls.len(), 1, "ARC must not call a summarization model");
    let checkpoint = calls[0]
        .iter()
        .find(|message| {
            message
                .content_as_display_text()
                .is_some_and(|text| text.starts_with("[CONVERSATION SUMMARY]"))
        })
        .unwrap_or_else(|| {
            panic!(
                "provider prompt must contain the ARC checkpoint: {:?}",
                calls[0]
                    .iter()
                    .map(|message| {
                        (
                            message.role.as_str(),
                            message.is_checkpoint,
                            message.content_as_display_text().unwrap_or_default().len(),
                        )
                    })
                    .collect::<Vec<_>>()
            )
        });
    assert!(checkpoint
        .content_as_display_text()
        .is_some_and(|text| text.contains(&first_tool_id.to_string())));
    drop(calls);

    let stored = store
        .get_history("user", chat_id, None, token())
        .await
        .unwrap();
    assert_eq!(
        stored
            .iter()
            .find(|message| message.id == first_tool_id)
            .unwrap()
            .content_as_display_text()
            .as_deref(),
        Some(payload(0).as_str())
    );
}

#[derive(Clone)]
struct MockSummarizerProvider {
    reply: std::result::Result<String, String>,
}

#[async_trait::async_trait]
impl ajelix_agent::provider::AIProvider for MockSummarizerProvider {
    fn provider_name(&self) -> &str {
        "mock-summarizer"
    }

    async fn send_message(
        &self,
        _messages: Vec<AgentMessage>,
        _context: AgentRunContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ajelix_agent::response::AgentResponse> {
        match &self.reply {
            Ok(text) => Ok(ajelix_agent::response::AgentResponse::success(
                "mock-summarizer",
                text.clone(),
                None,
            )),
            Err(err) => Err(ajelix_agent::AgentError::provider(err.clone())),
        }
    }

    async fn send_message_streaming(
        &self,
        _messages: Vec<AgentMessage>,
        _context: AgentRunContext,
        _cancellation: CancellationToken,
    ) -> ajelix_agent::Result<ajelix_agent::provider::ProviderStream> {
        Err(ajelix_agent::AgentError::provider("unused"))
    }

    fn get_tools(&self) -> Vec<ajelix_agent::tools::ProviderTool> {
        Vec::new()
    }
}

#[tokio::test]
async fn token_budgeted_tail_and_rolling_llm_summarizer_preserve_facts_across_compactions() {
    let chat_id = Uuid::new_v4();
    let mut ctx = context(chat_id);
    ctx.max_context_tokens = 128_000;
    let store = Arc::new(InMemoryMessageStore::new(Tokenizer::new("unavailable")));
    let summarizer = Arc::new(MockSummarizerProvider {
        reply: Ok(concat!(
            "===SESSION_INTENT===\n",
            "Benchmark vLLM 27B on 192.0.2.10 and optimize throughput.\n",
            "===CURRENT_STATE===\n",
            "C8 benchmark achieved 580 tok/s aggregate with DFlash2.\n",
            "===FILES_MODIFIED===\n",
            "- serve_27b_v1003.sh\n",
            "===FILES_EXAMINED===\n",
            "- bench_c8.sh\n",
            "===KEY_DECISIONS===\n",
            "- Dropped --swap-space flag (removed in V1).\n",
            "===PENDING_TASKS===\n",
            "- Compare MTP4 vs DFlash2 acceptance rate.\n",
            "===ERRORS_RESOLVED===\n",
            "- Fixed CRLF line endings via sed.\n",
            "===TECHNICAL_DETAILS===\n",
            "- Host 192.0.2.10, 4x V100-16GB, 580 tok/s @ C8.\n",
        )
        .to_owned()),
    });

    let compactor = SummarizingContextCompactor::with_tokenizer(
        store.clone(),
        Tokenizer::new("unavailable"),
    )
    .with_protected_recent_tokens(14_000)
    .with_summarizer(summarizer);

    let mut messages = vec![
        AgentMessage::system("Sys"),
        AgentMessage::user("Connect to 192.0.2.10 and benchmark vLLM."),
    ];
    for i in 0..20 {
        let mut call = AgentMessage::assistant("");
        call.tool_calls = Some(vec![AgentToolCall::new(
            format!("c-{i}"),
            0,
            "bash",
            json!({"command": format!("bash bench_{i}.sh")}).to_string(),
        )]);
        messages.push(call);
        messages.push(AgentMessage::tool(
            format!("c-{i}"),
            "bash",
            format!("step {i}\n{}", "log line ".repeat(600)),
        ));
    }
    messages.push(AgentMessage::user("Now compare results."));

    let res = compactor
        .force_compact(&messages, &ctx, token())
        .await
        .unwrap();
    assert!(res.was_compacted);
    // Token-budgeted tail keeps significantly more than the legacy 4 messages.
    assert!(
        res.compacted_messages.len() > 12,
        "expected rich recent tail, got {} messages",
        res.compacted_messages.len()
    );
    let checkpoint = res
        .compacted_messages
        .iter()
        .find(|m| m.is_checkpoint == Some(true))
        .unwrap()
        .content_as_display_text()
        .unwrap();
    assert!(checkpoint.contains("580 tok/s"), "{checkpoint}");
    assert!(checkpoint.contains("192.0.2.10"), "{checkpoint}");
    assert!(checkpoint.contains("target=\"bash bench_0.sh\""), "{checkpoint}");

    // Fallback path: if summarizer errors, deterministic rolling summary still
    // carries forward SESSION_INTENT and prior ARCHIVED_OBSERVATIONS across compaction #2.
    let failing = SummarizingContextCompactor::with_tokenizer(
        store.clone(),
        Tokenizer::new("unavailable"),
    )
    .with_protected_recent_tokens(4_000)
    .with_summarizer(Arc::new(MockSummarizerProvider {
        reply: Err("upstream timeout".into()),
    }));
    let mut second_cycle = res.compacted_messages.clone();
    for i in 20..30 {
        second_cycle.push(AgentMessage::user(format!("follow up {i}")));
        second_cycle.push(AgentMessage::assistant(format!(
            "reply {i} {}",
            "detail ".repeat(400)
        )));
    }
    let res2 = failing
        .force_compact(&second_cycle, &ctx, token())
        .await
        .unwrap();
    assert!(res2.was_compacted);
    let cp2 = res2
        .compacted_messages
        .iter()
        .find(|m| m.is_checkpoint == Some(true))
        .unwrap()
        .content_as_display_text()
        .unwrap();
    assert!(
        cp2.contains("Benchmark vLLM 27B on 192.0.2.10"),
        "compaction #2 must carry forward prior SESSION_INTENT: {cp2}"
    );
    assert!(
        cp2.contains("target=\"bash bench_0.sh\""),
        "compaction #2 must carry forward prior ARCHIVED_OBSERVATIONS: {cp2}"
    );
}
