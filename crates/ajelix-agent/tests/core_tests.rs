use ajelix_agent::context::{resolve_model_role, state_keys, AgentRunContext};
use ajelix_agent::defaults;
use ajelix_agent::loop_state::{LoopState, LoopStatus};
use ajelix_agent::message::{AgentContent, AgentContentPart, AgentMessage, AgentToolCall};
use ajelix_agent::response::{AgentResponse, AgentResponseUpdate, UpdateType};
use ajelix_agent::tokenizer::Tokenizer;
use serde_json::json;

#[test]
fn message_factories_and_display_match_sdk() {
    let user = AgentMessage::user_with_file("inspect", "a.txt", "ZGF0YQ==");
    assert_eq!(user.role, "user");
    assert!(user.is_multipart_content());
    assert_eq!(user.content_as_display_text().as_deref(), Some("inspect"));

    let multipart = AgentMessage::user_parts(vec![
        AgentContentPart::text("before"),
        AgentContentPart::text("<system-reminder>hidden</system-reminder>"),
        AgentContentPart::text("after"),
    ]);
    assert_eq!(
        multipart.content_as_display_text().as_deref(),
        Some("beforeafter")
    );

    let tool = AgentMessage::tool("call-1", "read_file", "ok");
    assert_eq!(tool.tool_call_id.as_deref(), Some("call-1"));
    assert_eq!(tool.name.as_deref(), Some("read_file"));
}

#[test]
fn content_json_is_string_or_typed_parts() {
    let text = serde_json::to_value(AgentMessage::user("hello")).unwrap();
    assert_eq!(text["content"], json!("hello"));
    assert!(text.get("ToolCalls").is_none());

    let parts = AgentMessage::user_parts(vec![
        AgentContentPart::text("look"),
        AgentContentPart::image_base64("aGk=", "image/png", None),
    ]);
    let encoded = serde_json::to_string(&parts).unwrap();
    let decoded: AgentMessage = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, parts);
    match decoded.content.unwrap() {
        AgentContent::Parts(parts) => assert_eq!(parts.len(), 2),
        _ => panic!("expected parts"),
    }
}

#[test]
fn tool_arguments_remain_unset_when_empty() {
    let call = AgentToolCall::new("id", 0, "ping", "");
    assert!(call.arguments_json().unwrap().is_none());
    let call = AgentToolCall::new("id", 0, "add", r#"{"a":2}"#);
    assert_eq!(call.arguments_json().unwrap(), Some(json!({"a": 2})));
}

#[test]
fn partial_calls_merge_by_index_and_id_in_arrival_order() {
    let mut state = LoopState::default();
    state.apply_tool_delta(0, Some("first"), Some("alpha"), Some("{\"x\":"));
    state.apply_tool_delta(0, None, None, Some("1}"));
    state.apply_tool_delta(0, Some("second"), Some("beta"), Some("{\"y\":"));
    state.apply_tool_delta(0, Some("second"), None, Some("2}"));
    state.finalize_tool_calls();
    assert_eq!(state.tool_calls.len(), 2);
    assert_eq!(state.tool_calls[0].id, "first");
    assert_eq!(state.tool_calls[0].function.arguments, "{\"x\":1}");
    assert_eq!(state.tool_calls[1].id, "second");
    assert_eq!(state.tool_calls[1].function.arguments, "{\"y\":2}");
}

#[test]
fn pending_call_without_id_is_supported_and_retry_preserves_loop_counters() {
    let mut state = LoopState {
        iteration: 4,
        consecutive_tool_count: 2,
        last_tool_call_hash: Some("hash".into()),
        ..LoopState::default()
    };
    state.apply_tool_delta(0, None, Some("ping"), Some("{}"));
    state.total_prompt_tokens = 12;
    state.iteration_prompt_tokens = 5;
    state.iteration_completion_tokens = 3;
    state.accumulate_totals();
    state.reset_for_retry();
    assert_eq!(state.iteration, 4);
    assert_eq!(state.consecutive_tool_count, 2);
    assert_eq!(state.last_tool_call_hash.as_deref(), Some("hash"));
    assert_eq!(state.total_prompt_tokens, 17);
    assert!(state.tool_call_builders.is_empty());
    assert_eq!(state.iteration_prompt_tokens, 0);

    state.status = LoopStatus::Error;
    state.reset();
    assert_eq!(state.status, LoopStatus::Running);
}

#[test]
fn response_constructors_and_update_metadata_cover_terminal_states() {
    assert!(AgentResponse::error("a", "bad").is_error());
    assert!(!AgentResponse::incomplete("a", "next").is_complete);
    let update = AgentResponseUpdate::retrying("a", 1, 12, 1500, "High demand");
    assert_eq!(update.kind, UpdateType::RetryingAfterError);
    assert_eq!(update.metadata.unwrap()["maxAttempts"], json!(12));
    let reset = AgentResponseUpdate::stream_reset("a", "retry");
    assert_eq!(reset.kind, UpdateType::StreamReset);
}

#[test]
fn run_context_clone_resets_child_accounting_and_tool_scope() {
    let mut parent = AgentRunContext {
        current_agent_id: Some("parent".into()),
        total_prompt_tokens: 50,
        ..AgentRunContext::default()
    };
    parent.state.set("number", 7_i32);
    parent.state.set_json("json", json!({"nested": true}));
    let child = parent.clone_for_agent("child");
    assert_eq!(child.parent_agent_id.as_deref(), Some("parent"));
    assert_eq!(child.current_agent_id.as_deref(), Some("child"));
    assert_eq!(child.total_prompt_tokens, 0);
    assert!(child.allowed_tools.is_none());
    assert_eq!(child.state.get::<i32>("number"), Some(&7));

    let encoded = parent.serialize();
    let restored = AgentRunContext::deserialize(&encoded).unwrap();
    assert_eq!(restored.state.u64("number"), Some(7));
    assert_eq!(
        restored.state.get::<serde_json::Value>("json").unwrap()["nested"],
        json!(true)
    );
}

#[test]
fn model_role_prefers_explicit_then_byo_main_model_then_default() {
    let mut context = AgentRunContext {
        model: "tenant/model".into(),
        ..AgentRunContext::default()
    };
    assert_eq!(
        resolve_model_role(&context, state_keys::VISION_MODEL, "default"),
        "default"
    );
    context
        .state
        .set(state_keys::LLM_BASE_URL, "https://tenant".to_owned());
    assert_eq!(
        resolve_model_role(&context, state_keys::VISION_MODEL, "default"),
        "tenant/model"
    );
    context
        .state
        .set(state_keys::VISION_MODEL, "vision".to_owned());
    assert_eq!(
        resolve_model_role(&context, state_keys::VISION_MODEL, "default"),
        "vision"
    );
}

#[test]
fn defaults_keep_long_running_budgets() {
    assert_eq!(defaults::agent_loop::TIMEOUT_MINUTES, 2_880);
    assert_eq!(defaults::resilience::GLOBAL_TIMEOUT_MINUTES, 2_880);
    assert_eq!(defaults::resilience::streaming::MAX_RETRIES, 12);
    assert_eq!(defaults::memory::PROTECTED_RECENT_MESSAGES, 4);
    assert_eq!(defaults::memory::COMPACTION_TRIGGER_PERCENT, 90);
    assert_eq!(
        defaults::model_context_windows::resolve(Some("claude-haiku-4-5")),
        200_000
    );
}

#[test]
fn tokenizer_supports_o200k_and_deterministic_fallback() {
    let exact = Tokenizer::o200k();
    assert!(exact.count("hello world") > 0);
    assert!(exact.count_messages(&[AgentMessage::user("hello")]) > exact.count("hello"));
    let fallback = Tokenizer::new("unavailable");
    assert!(!fallback.is_exact());
    assert_eq!(fallback.count("12345678"), 2);
    assert_eq!(fallback.count("123456789"), 3);
}

struct OneResponseProvider;

#[async_trait::async_trait]
impl ajelix_agent::provider::AIProvider for OneResponseProvider {
    fn provider_name(&self) -> &str {
        "test"
    }

    async fn send_message(
        &self,
        _messages: Vec<AgentMessage>,
        _context: AgentRunContext,
        _cancellation: ajelix_agent::CancellationToken,
    ) -> ajelix_agent::Result<AgentResponse> {
        Ok(AgentResponse::success("test", "saved", None))
    }

    async fn send_message_streaming(
        &self,
        _messages: Vec<AgentMessage>,
        _context: AgentRunContext,
        _cancellation: ajelix_agent::CancellationToken,
    ) -> ajelix_agent::Result<ajelix_agent::provider::ProviderStream> {
        use ajelix_agent::provider::ProviderResponseChunk;
        Ok(Box::pin(futures::stream::iter([
            Ok(ProviderResponseChunk {
                content: Some("saved".into()),
                ..ProviderResponseChunk::default()
            }),
            Ok(ProviderResponseChunk {
                is_complete: true,
                finish_reason: Some("stop".into()),
                ..ProviderResponseChunk::default()
            }),
        ])))
    }

    fn get_tools(&self) -> Vec<ajelix_agent::tools::ProviderTool> {
        Vec::new()
    }
}

struct PartialThenPendingProvider;

#[async_trait::async_trait]
impl ajelix_agent::provider::AIProvider for PartialThenPendingProvider {
    fn provider_name(&self) -> &str {
        "test-partial-pending"
    }

    async fn send_message(
        &self,
        _messages: Vec<AgentMessage>,
        _context: AgentRunContext,
        _cancellation: ajelix_agent::CancellationToken,
    ) -> ajelix_agent::Result<AgentResponse> {
        Ok(AgentResponse::success("test", "partial", None))
    }

    async fn send_message_streaming(
        &self,
        _messages: Vec<AgentMessage>,
        _context: AgentRunContext,
        cancellation: ajelix_agent::CancellationToken,
    ) -> ajelix_agent::Result<ajelix_agent::provider::ProviderStream> {
        use ajelix_agent::provider::ProviderResponseChunk;
        Ok(Box::pin(async_stream::stream! {
            yield Ok(ProviderResponseChunk {
                content: Some("partial".into()),
                ..ProviderResponseChunk::default()
            });
            cancellation.cancelled().await;
            std::future::pending::<()>().await;
        }))
    }

    fn get_tools(&self) -> Vec<ajelix_agent::tools::ProviderTool> {
        Vec::new()
    }
}

#[tokio::test]
async fn streaming_run_finishes_and_persists_assistant_response() {
    use ajelix_agent::agent::{Agent, AgentConfig, AgentRunner};
    use ajelix_agent::agent_loop::AgentLoop;
    use ajelix_agent::memory::{InMemoryMessageStore, MessageStore};
    use ajelix_agent::tools::{ToolExecutor, ToolRegistry};
    use futures::StreamExt;
    use std::sync::Arc;
    use std::time::Duration;

    let store = Arc::new(InMemoryMessageStore::new(Tokenizer::default()));
    let tools = ToolRegistry::new();
    let agent_loop = AgentLoop::new(
        Arc::new(OneResponseProvider),
        tools.clone(),
        Arc::new(ToolExecutor::new(tools.clone())),
    );
    let agent = Agent::new(
        AgentConfig::new("test", "test"),
        agent_loop,
        store.clone(),
        Vec::new(),
        tools,
        None,
        None,
        ajelix_agent::middleware::AgentMiddlewarePipeline::default(),
    );
    let chat_id = uuid::Uuid::new_v4();
    let context = AgentRunContext {
        user_id: "user".into(),
        chat_id,
        project_id: uuid::Uuid::new_v4(),
        model: "test-model".into(),
        current_agent_id: Some(agent.id().into()),
        ..AgentRunContext::default()
    };

    let user_message = AgentMessage::user("hello");
    let user_message_id = user_message.id;
    let updates = tokio::time::timeout(
        Duration::from_secs(2),
        agent
            .run_streaming_from_store(
                user_message,
                context,
                ajelix_agent::CancellationToken::new(),
            )
            .collect::<Vec<_>>(),
    )
    .await
    .expect("streaming run must terminate after loop_complete");
    assert!(updates
        .iter()
        .any(|update| update.kind == UpdateType::LoopComplete));
    let history = store
        .get_history(
            "user",
            chat_id,
            None,
            ajelix_agent::CancellationToken::new(),
        )
        .await
        .unwrap();
    let start = updates
        .iter()
        .find(|update| update.kind == UpdateType::MessageStart)
        .unwrap();
    assert_eq!(
        start.metadata.as_ref().unwrap()["userMessageId"],
        json!(user_message_id),
        "start={:?} expected={} stored={}",
        start.metadata,
        user_message_id,
        history[0].id
    );
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].role, "user");
    assert_eq!(history[1].role, "assistant");
    assert_eq!(
        history[1].content_as_display_text().as_deref(),
        Some("saved")
    );
}

#[tokio::test]
async fn cancellation_during_provider_stream_emits_one_terminal_and_persists_partial() {
    use ajelix_agent::agent::{Agent, AgentConfig, AgentRunner};
    use ajelix_agent::agent_loop::AgentLoop;
    use ajelix_agent::memory::{InMemoryMessageStore, MessageStore};
    use ajelix_agent::tools::{ToolExecutor, ToolRegistry};
    use ajelix_agent::CancellationToken;
    use futures::StreamExt;
    use std::sync::Arc;
    use std::time::Duration;

    let store = Arc::new(InMemoryMessageStore::new(Tokenizer::default()));
    let tools = ToolRegistry::new();
    let agent_loop = AgentLoop::new(
        Arc::new(PartialThenPendingProvider),
        tools.clone(),
        Arc::new(ToolExecutor::new(tools.clone())),
    );
    let agent = Agent::new(
        AgentConfig::new("test", "test"),
        agent_loop,
        store.clone(),
        Vec::new(),
        tools,
        None,
        None,
        ajelix_agent::middleware::AgentMiddlewarePipeline::default(),
    );
    let chat_id = uuid::Uuid::new_v4();
    let context = AgentRunContext {
        user_id: "user".into(),
        chat_id,
        project_id: uuid::Uuid::new_v4(),
        model: "test-model".into(),
        current_agent_id: Some(agent.id().into()),
        ..AgentRunContext::default()
    };
    let cancellation = CancellationToken::new();
    let mut stream =
        agent.run_streaming_from_store(AgentMessage::user("hello"), context, cancellation.clone());
    let mut updates = Vec::new();
    while let Some(update) = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("cancelled streaming run must drain its terminal update")
    {
        let received_partial =
            update.kind == UpdateType::Content && update.content.as_deref() == Some("partial");
        updates.push(update);
        if received_partial {
            cancellation.cancel();
        }
    }
    drop(stream);

    assert_eq!(
        updates
            .iter()
            .filter(|update| update.kind == UpdateType::Cancellation)
            .count(),
        1
    );
    assert_eq!(
        updates
            .iter()
            .filter(|update| update.kind == UpdateType::LoopComplete)
            .count(),
        1
    );
    let terminal = updates.last().unwrap();
    assert_eq!(terminal.kind, UpdateType::LoopComplete);
    assert_eq!(
        terminal.metadata.as_ref().unwrap()["status"],
        json!("Cancelled")
    );

    let history = store
        .get_history("user", chat_id, None, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].role, "user");
    assert_eq!(history[1].role, "assistant");
    assert_eq!(
        history[1].content_as_display_text().as_deref(),
        Some("partial")
    );
}

#[test]
fn provider_auth_errors_keep_status_and_upstream_detail() {
    use ajelix_agent::error::{AgentError, ErrorKind};
    let error = AgentError::new(
        ErrorKind::Http,
        "Provider returned 403: {\"error\":{\"message\":\"tenant mismatch\"}}",
    )
    .with_status(403);
    let reason = ajelix_agent::agent_loop::provider_auth_message(&error);
    assert!(reason.starts_with("HTTP 403:"));
    assert!(reason.contains("tenant mismatch"));
}

/// An agent's `tools` list is a POLICY, not a hint: a tool outside it must not
/// be advertised to the model AND must be refused if the model calls it anyway.
/// Only the schema filter used to exist, so a hallucinated call still ran.
#[tokio::test]
async fn tool_policy_hides_and_refuses_tools_outside_the_agent_list() {
    use ajelix_agent::tools::{
        AgentTool, ToolExecutionContext, ToolExecutor, ToolRegistry, ToolResult,
    };
    use ajelix_agent::AgentToolCall;
    use serde_json::json;
    use std::sync::Arc;

    struct Echo(&'static str);
    #[async_trait::async_trait]
    impl AgentTool for Echo {
        fn name(&self) -> &str {
            self.0
        }
        fn description(&self) -> &str {
            "echo"
        }
        fn parameters_schema(&self) -> serde_json::Value {
            json!({"type": "object", "properties": {}})
        }
        async fn execute(
            &self,
            _arguments: serde_json::Value,
            _context: ToolExecutionContext,
            _cancellation: ajelix_agent::CancellationToken,
        ) -> ajelix_agent::Result<ToolResult> {
            Ok(ToolResult::success("ran"))
        }
    }

    let registry = ToolRegistry::new();
    registry.register(Arc::new(Echo("read_file")));
    registry.register(Arc::new(Echo("write_file")));

    let allowed: std::collections::BTreeSet<String> =
        ["read_file".to_string()].into_iter().collect();
    let context = AgentRunContext {
        allowed_tools: Some(allowed.clone()),
        ..AgentRunContext::default()
    };

    // 1. The schema list must not offer the excluded tool.
    let advertised = registry
        .to_provider_tools_for_context(
            Some(&context),
            Some(&allowed),
            &ajelix_agent::CancellationToken::new(),
        )
        .await;
    let names: Vec<&str> = advertised.iter().map(|tool| tool.function.name.as_str()).collect();
    assert_eq!(names, vec!["read_file"], "only the allowed tool is offered");

    // 2. Execution must refuse it even though the registry can resolve it.
    let executor = ToolExecutor::new(registry);
    let call = AgentToolCall::new("call-1", 0, "write_file", "{}");
    let result = executor
        .execute(
            "write_file",
            json!({}),
            ToolExecutionContext::new(&call, &context, ajelix_agent::CancellationToken::new()),
        )
        .await
        .unwrap();
    assert!(result.is_error, "out-of-policy tool must not run");
    assert_eq!(result.error_code.as_deref(), Some("TOOL_NOT_ALLOWED"));
    assert_ne!(result.output, "ran");

    // 3. An allowed tool still runs.
    let call = AgentToolCall::new("call-2", 0, "read_file", "{}");
    let ok = executor
        .execute(
            "read_file",
            json!({}),
            ToolExecutionContext::new(&call, &context, ajelix_agent::CancellationToken::new()),
        )
        .await
        .unwrap();
    assert!(!ok.is_error);
    assert_eq!(ok.output, "ran");
}
